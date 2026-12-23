//! The safety-net indications (**core**, B1, B2): what the screen says about the state of the
//! nets, the inhibitions in force, the surveillance feeds and the freshness of the picture. A pure
//! function of read-only inputs (M5 design rules 1 and 2, ND-04); it appends to the list a map and
//! traffic build already made and does not clear it.
//!
//! # The rule that keeps every existing frame unchanged
//!
//! The banner is drawn whenever something is not well, and **nothing at all is drawn when every
//! net is running, no inhibition is in force, every feed is live and the picture is fresh**: no
//! primitive, no empty box. A frame with all well is the frame the map and traffic alone make,
//! byte for byte. The one standing exception is the `NOT PROVIDED` status line, drawn for as long
//! as a function this build does not implement has never reported.
//!
//! # The banner
//!
//! One line per condition, in the alert colour, in a box with an outline. It cannot be dismissed:
//! it is a function of the state and nothing else, so it lasts exactly as long as the condition.
//! When the projection reserves a header band above traffic, the banner uses a compact layout in
//! that band; otherwise it retains the original position. The box has an **opaque** background.
//! Targets hidden by the ordinary layout are counted on the banner, `TARGETS UNDER BANNER: n`.
//! The target set is a required input (an empty set is a real value that says there are none).
//!
//! Lines, in priority order:
//! * `PICTURE FROZEN <age>` when the newest track update is at least the configured limit old
//!   (an age one nanosecond under the limit shows nothing), or when there has been none;
//!   `PICTURE TIME INCONSISTENT` when the newest update is dated after now.
//! * `SAFETY RECORD INCOMPLETE: ...` when the record has lost something: event log overflow,
//!   suppressions lost to a full log, expired inhibitions waiting for their review event,
//!   refused state reports or clipped texts (counts of each that is not zero).
//! * One line per net that is not plainly running, most severe first (unavailable, then degraded,
//!   then inhibited; net order within a class): name, state, reason, area, count, age of the
//!   state, and the number of inhibitions in force. A net whose suppressions were lost to a full
//!   log reads degraded (`SUPPRESSION LOG FULL`). A net with other degradations in force besides
//!   the one its line names has a second line right after it, `<NET> ALSO: <REASON> <count>, ...`
//!   (see [`net_also_line`]), so no reason hides behind another. A function this build does not
//!   implement (area proximity, approach path) that has never reported takes no row: it is named
//!   once in the fixed status line `NOT PROVIDED: ...` (bottom left of the frame), so two
//!   always-true lines never fill the banner and hide a real condition. One that reports anything
//!   else, or has an inhibition in force, is a real condition and takes a row.
//! * One line per feed that is not live: `SLOW`/`LOST` with message age, `NO MESSAGE SEEN`,
//!   `REJECTED <count>` when only source frames were rejected, `CLOCK MISMATCH`, `DISCONNECTED`,
//!   or a visible `>49D` lower bound if the age field is too small. A STATUS heartbeat does not
//!   count as a surveillance MESSAGE.
//! * `INHIBITION AREAS NOT DRAWN: N` when an area has a vertex that does not project.
//!
//! If the lines do not fit the frame, the last visible line reads `+N MORE STATES NOT SHOWN`.
//! A build that fails is an alarm (see [`build_safety`]). A line is longer than a small frame is
//! wide on some screens; the rasterizer clips it at the frame edge, and the frame is meant for
//! the facility display sizes.
//!
//! # Inhibition areas
//!
//! Every inhibition in force is drawn as a closed outline in the alert colour with a label at its
//! highest vertex: the net, the end time in UTC, the author and the reason cut to 16 characters.
//! Edges are straight on the glass between the projected vertices (the same straight edges in
//! latitude and longitude that suppression tests, see `oa_net_state::geom`). Labels do not avoid
//! one another or the data blocks (LS-401).
//!
//! # Budgets (A7.1)
//!
//! The list capacities are [`safety_caps`], added to the map's and the traffic's with
//! `traffic::caps_add`. The work of a build is charged beforehand by [`safety_work_charge`]
//! against [`MAX_SAFETY_WORK`]. A scene's own charge (`scene::MAX_SCENE_WORK`, 2^40) is not raised:
//! the safety layer adds a few tens of thousands at most.

use crate::core::font::{text_width_units, CAP_HEIGHT};
use crate::core::list::{
    begin_polyline_w, push_line, push_rect, push_text, push_vertex, DisplayError, DisplayList,
    ListCaps, ALIGN_CENTRE, ALIGN_LEFT, ALIGN_RIGHT,
};
use crate::core::palette;
use crate::core::profile::{follow_size, TextSizes, TEXT_SIZES_TODAY};
use crate::core::project::{project, Projection};
use crate::core::scene::legend_strip_px;
use crate::core::status_strip::{regional_status_plan_with, StatusStripPlacement, StatusStripRow};
use crate::core::text::{
    text_clear, text_clipped, text_new, text_push_char, text_push_dec, text_push_str, text_str,
    TextBuf, TEXT_BYTES,
};
use crate::core::traffic::{targets_columns, TargetSet, MAX_TARGETS};
use oa_net_state::geom::MAX_VERTICES;
use oa_net_state::inhibit::{
    events_overflow, in_force, inhibits_expired_waiting, inhibits_slice, suppressed_overflow,
    text_of, InhibitTable, Inhibition, INHIBIT_CAP, OPEN_END,
};
use oa_net_state::net::{
    net_index, net_name, net_statuses, reason_text, state_rejected, status_needs_banner,
    AlsoReasons, Area, NetId, NetState, NetStatus, Reason, StateTable, NETS, REASONS,
};

/// Inhibition outlines use the map text layer, above the map and below traffic.
pub const LAYER_INHIBIT: u8 = 6;
/// Inhibition captions are protected safety text, not declutterable map labels. Layer 7 is
/// otherwise used only by non-text trail primitives; captions remain below traffic on layer 8.
pub const LAYER_INHIBITION_CAPTION: u8 = 7;
/// The banner's box and its text, above every other layer.
pub const LAYER_BANNER_BG: u8 = 14;
pub const LAYER_BANNER: u8 = 15;
/// The status notes (`NOT PROVIDED`, the data age). The same layer as the banner box: a layer draws
/// rectangles before text, so the notes are never under the strip's opaque backdrop, and they stay
/// off the banner's own text layer so a banner row is never mistaken for a note.
pub const LAYER_STATUS_NOTE: u8 = LAYER_BANNER_BG;

/// Most surveillance feeds the display lists. A7.1: ND-04 names the surveillance feeds of a
/// facility (primary and secondary radar, ADS-B, a second site); eight is more than a facility
/// has, and a configuration with more is refused rather than cut.
pub const MAX_FEEDS: usize = 8;
/// Bytes of a feed's name.
pub const FEED_NAME_BYTES: usize = 8;
/// Banner lines: the picture, the record, the four nets and the line of each net's other
/// degradations, the conflict probe's two lines, the feeds, the unplaced-areas notice, the targets
/// under the banner, the "more states" line that replaces a last one, and the two lines of a
/// display that does not present what it was sent.
pub const MAX_BANNER_LINES: usize =
    1 + 1 + 2 * oa_net_state::net::NET_COUNT + 2 + MAX_FEEDS + 1 + 1 + 2;

/// Longest a net's "also" line is written before it says how many reasons it left out, bytes: the
/// 119 characters of the longest net line less the "more" tail (at most nine bytes, ` +13 MORE`),
/// so the line with its tail needs no more room.
const ALSO_LINE_CHARS: usize = 110;

pub const BANNER_SIZE: u8 = 12;
const BANNER_PITCH: i32 = 16;
const BANNER_X: i32 = 8;
const BANNER_PAD: i32 = 4;
pub const LABEL_SIZE: u8 = 10;
/// Longest reason text in an area's label, characters.
const LABEL_REASON_CHARS: usize = 16;

/// Most the work charge of one build can be: every inhibition's vertices projected and drawn
/// once, and every banner line and label written once. A7.1: the figure is the sum of these
/// bounds, 64 * (32 + 1) vertices plus 80 texts of 128 bytes, about 10 thousand, not a measured
/// time; the build refuses a state whose charge is over it, which no valid state is.
pub const MAX_SAFETY_WORK: usize =
    INHIBIT_CAP * (MAX_VERTICES + 1) + (INHIBIT_CAP + MAX_BANNER_LINES) * TEXT_BYTES;

/// The state of one surveillance feed as the display is told it (the shell classifies it from the
/// feed's own monitoring; this is plain data).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedState {
    Live,
    /// Late: no message for `age_ms`, but not yet lost.
    Slow {
        age_ms: u32,
    },
    /// Lost: no message for `age_ms`.
    Lost {
        age_ms: u32,
    },
    /// No framed MESSAGE is present in this health snapshot; status heartbeats do not imply data.
    NoMessageSeen,
    /// Source frames were rejected, with no MESSAGE accepted by the frame reader.
    RejectedInput {
        count: u64,
    },
    /// The latest MESSAGE timestamp is later than the caller's comparison time.
    ClockMismatch,
    /// A slow-feed age exceeds the legacy millisecond display field; the banner says `>49D`.
    SlowAgeOverflow,
    /// A lost-feed age exceeds the legacy millisecond display field; the banner says `>49D`.
    LostAgeOverflow,
    /// The bridge reports a disconnected or reconnecting transport.
    Disconnected,
    /// Surveillance processing omitted work during the reported interval.
    CoverageLimited,
    /// The supplied health evidence is inconsistent.
    InvalidHealth,
    /// A radar's registration is held on its last good estimate because ADS-B references that
    /// disagree with it have orphaned plots into new radar-only tracks (OA-TRK-074); `events` is
    /// the number of times it has been raised. The feed name is the radar.
    RegistrationSuspect {
        events: u64,
    },
    /// A radar has taken no ADS-B reference though its prior has widened to its largest: its bias
    /// is beyond what registration can reach (OA-TRK-445); `events` is the number of times it has
    /// been raised. The feed name is the radar.
    RegistrationNotConverging {
        events: u64,
    },
    /// More radars have a registration notice than the feed lines have room for; `radars` is how
    /// many are not named (OA-DSP-144). The feed name is not read.
    RegistrationMore {
        radars: u64,
    },
    /// More kinds of notice have something to say than the feed lines have room for; `notices` is
    /// how many radars, sources and notices of the kinds without a line there are (OA-DSP-144).
    /// The feed name is not read.
    NoticesMore {
        notices: u64,
    },
}

/// One feed: its name (ASCII, zero padded) and state.
// A7.2: cold struct, size guard waived (at most eight per frame).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedStatus {
    pub name: [u8; FEED_NAME_BYTES],
    pub state: FeedState,
}

/// Everything the safety indications read. Plain data, borrowed, read only.
// A7.2: cold struct, size guard waived (one per frame).
#[derive(Clone, Copy, Debug)]
pub struct SafetyScene<'a> {
    pub states: &'a StateTable,
    pub inhibits: &'a InhibitTable,
    pub now_ns: i64,
    pub feeds: &'a [FeedStatus],
    /// Time of the newest track update, or `None` if there has been none.
    pub newest_track_ns: Option<i64>,
    /// The picture is frozen when the newest update is at least this old. From configuration, no
    /// default; positive.
    pub frozen_limit_ns: i64,
    /// The targets drawn: those under the opaque banner are counted on it. Required.
    pub targets: &'a TargetSet,
    /// The conflict probe's state, from the session that runs it.
    pub probe: ProbeBanner,
}

/// What the conflict probe could not do in its last cycle, for the banner. Plain counts: a zero is
/// no line. The probe is a research function with no net of its own in the state table, so it
/// reports here.
// A7.2: cold struct, size guard waived (one per frame).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ProbeBanner {
    /// Pairs the cycle's work budget left unevaluated.
    pub pairs_not_evaluated: u32,
    /// Special-use volumes of the airspace model that were not loaded.
    pub sua_not_loaded: u32,
    /// Special-use areas the controller holds inactive: a standing line, because an inactive area
    /// is not probed and only the controller's word says so.
    pub sua_inactive: u32,
}

/// What a safety build drew. A7.2: cold struct, size guard waived (one per frame).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SafetyStats {
    pub banner_lines: u32,
    pub nets_shown: u32,
    pub feeds_shown: u32,
    pub frozen: bool,
    pub inhibitions_drawn: u32,
    /// Areas not drawn because a vertex does not project. Said on the banner.
    pub inhibitions_unplaced: u32,
    pub text_clipped: u32,
    /// The newest track update is dated after now.
    pub time_inconsistent: bool,
    /// A loss of the safety record is on the banner.
    pub record_incomplete: bool,
    /// Banner lines left out for want of room (said on the last line).
    pub banner_hidden: u32,
    /// Targets whose symbol is under the opaque banner box.
    pub targets_under_banner: u32,
    /// Functions named on the `NOT PROVIDED` status line instead of taking a banner row.
    pub not_provided: u32,
    /// Conflict probe lines on the banner (zero, one or two).
    pub probe_lines: u32,
}

/// List capacities for every safety primitive the build can add, to be added to the map's and the
/// traffic's (`traffic::caps_add`).
pub fn safety_caps() -> ListCaps {
    // Every inhibition label, every banner line and the `NOT PROVIDED` status line.
    let texts = INHIBIT_CAP + MAX_BANNER_LINES + 1;
    ListCaps {
        // The outline of the banner box.
        lines: 4,
        // The banner's backdrop.
        rects: 1,
        circles: 0,
        polylines: INHIBIT_CAP,
        // Each outline repeats its first vertex to close.
        poly_vertices: INHIBIT_CAP * (MAX_VERTICES + 1),
        texts,
        text_bytes: texts * TEXT_BYTES,
    }
}

/// The work a build of `s` is charged: vertices of the inhibitions held, and the texts it can
/// write, bounded by what the tables hold (C7), before any is done.
pub fn safety_work_charge(s: &SafetyScene<'_>) -> u128 {
    let held = inhibits_slice(s.inhibits).len();
    let verts: usize = inhibits_slice(s.inhibits)
        .iter()
        .map(|i| usize::from(i.area.n) + 1)
        .sum();
    (verts + (held + MAX_BANNER_LINES) * TEXT_BYTES) as u128
}

/// Civil date and time of day (UTC) of a time in nanoseconds since the epoch: year, month, day,
/// hour, minute. Integer arithmetic (the days-from-civil method).
pub fn utc_parts(ns: i64) -> (i64, u8, u8, u8, u8) {
    let secs = i64::div_euclid(ns, 1_000_000_000);
    let days = i64::div_euclid(secs, 86_400);
    let rem = i64::rem_euclid(secs, 86_400);
    let z = days + 719_468;
    let era = i64::div_euclid(z, 146_097);
    let doe = i64::rem_euclid(z, 146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (
        y,
        u8::try_from(m).unwrap_or(0),
        u8::try_from(d).unwrap_or(0),
        u8::try_from(rem / 3600).unwrap_or(0),
        u8::try_from(rem % 3600 / 60).unwrap_or(0),
    )
}

fn push_signed(b: &mut TextBuf, v: i64) {
    if v < 0 {
        text_push_char(b, b'-');
    }
    text_push_dec(b, v.unsigned_abs(), 0);
}

fn push_dec2(b: &mut TextBuf, v: u8) {
    text_push_dec(b, u64::from(v), 2);
}

/// Largest number a banner line writes in full: beyond it the line shows the cap and a `+`, so
/// that the longest line (the longest reason, an area, a count, an age and the inhibitions) always
/// fits the text buffer and a line is never cut mid-way.
const SHOW_MAX: u64 = 999_999;

fn push_capped(b: &mut TextBuf, v: u64, cap: u64) {
    text_push_dec(b, v.min(cap), 0);
    if v > cap {
        text_push_char(b, b'+');
    }
}

/// Appends `ns` as seconds with one decimal and an `S` (negative reads as zero).
fn push_tenths(b: &mut TextBuf, ns: i64) {
    let ns = ns.max(0);
    text_push_dec(b, (ns / 1_000_000_000) as u64, 0);
    text_push_char(b, b'.');
    text_push_dec(b, (ns % 1_000_000_000 / 100_000_000) as u64, 0);
    text_push_char(b, b'S');
}

/// Appends an age as whole seconds and an `S`, or `--` when unknown.
fn push_age(b: &mut TextBuf, age_ns: Option<i64>) {
    match age_ns {
        Some(a) => {
            push_capped(b, (a.max(0) / 1_000_000_000) as u64, SHOW_MAX);
            text_push_char(b, b'S');
        }
        None => text_push_str(b, "--"),
    }
}

/// The banner line of a net that is not plainly running.
pub fn net_line(b: &mut TextBuf, s: &NetStatus) {
    text_clear(b);
    text_push_str(b, net_name(s.net));
    match s.state {
        NetState::Running => text_push_str(b, " RUNNING"),
        NetState::Inhibited => {
            text_push_str(b, " INHIBITED: ");
            push_capped(b, u64::from(s.inhibitions), SHOW_MAX);
            text_push_str(b, " IN FORCE");
        }
        NetState::Degraded {
            reason,
            area,
            count,
        } => {
            text_push_str(b, " DEGRADED: ");
            text_push_str(b, reason_text(reason));
            match area {
                Area::Whole => text_push_str(b, ", WHOLE"),
                Area::Polygon(id) => {
                    text_push_str(b, ", AREA ");
                    push_capped(b, u64::from(id), SHOW_MAX);
                }
            }
            text_push_str(b, ", COUNT ");
            push_capped(b, u64::from(count), SHOW_MAX);
        }
        NetState::Unavailable { reason } => {
            text_push_str(b, " UNAVAILABLE: ");
            text_push_str(b, reason_text(reason));
        }
    }
    text_push_str(b, ", AGE ");
    push_age(b, s.age_ns);
    if s.inhibitions > 0 && s.state != NetState::Inhibited {
        text_push_str(b, ", INH ");
        push_capped(b, u64::from(s.inhibitions), 999);
    }
}

/// The banner line of the degradations a net has besides the one its own line names, or an empty
/// line (and false) when it has none: `MSAW ALSO: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN 3`.
/// A reason that would take the line past [`ALSO_LINE_CHARS`] is not written; the tail
/// ` +N MORE` says how many.
pub fn net_also_line(b: &mut TextBuf, s: &NetStatus) -> bool {
    text_clear(b);
    if s.also.is_empty() {
        return false;
    }
    text_push_str(b, net_name(s.net));
    text_push_str(b, " ALSO: ");
    let mut left = s.also.len();
    let mut first = true;
    for (reason, count) in s.also.iter() {
        let before = *b;
        if !first {
            text_push_str(b, ", ");
        }
        text_push_str(b, reason_text(reason));
        text_push_char(b, b' ');
        push_capped(b, u64::from(count), SHOW_MAX);
        // A reason the buffer (128 bytes) cannot take whole is clipped, not written; the line is
        // then not kept, or its separator and count would stand without it.
        if text_clipped(b) || text_str(b).len() > ALSO_LINE_CHARS {
            *b = before;
            break;
        }
        first = false;
        left = left.saturating_sub(1);
    }
    if left > 0 {
        text_push_str(b, " +");
        text_push_dec(b, u64::try_from(left).unwrap_or(u64::MAX), 0);
        text_push_str(b, " MORE");
    }
    true
}

/// One notice of a feed that is not live: the text of its banner line and what it means. The
/// handbook's feed-notice table is written from these rows (`tools/gen_handbook_ref.py`);
/// `tests/feed_table.rs` draws every [`FeedState`] and holds its line to its row, so the table
/// cannot differ from the code. In `shown`, `<name>` is the feed's name, `<age>` its age in
/// seconds to a tenth and an S, `<count>` and `<events>` a count and `<radars>` a number of radars. Rows
/// are kept in the shape that script reads: one literal for each const, strings on one line.
// A7.2: cold struct (a const table of documentation), size guard waived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedNoticeDoc {
    /// The [`FeedState`] variant.
    pub state: &'static str,
    pub shown: &'static str,
    pub means: &'static str,
    pub req: &'static str,
}

pub const FEED_SLOW: FeedNoticeDoc = FeedNoticeDoc {
    state: "Slow",
    shown: "FEED <name> SLOW - REPORT TO TECHNICIAN, AGE <age>",
    means: "No message for the age shown, in seconds, but the feed is not yet lost.",
    req: "OA-DSP-064",
};
pub const FEED_LOST: FeedNoticeDoc = FeedNoticeDoc {
    state: "Lost",
    shown: "FEED <name> LOST - REPORT TO TECHNICIAN, AGE <age>",
    means: "No message for the age shown, in seconds: the feed is lost.",
    req: "OA-DSP-064",
};
pub const FEED_NO_MESSAGE_SEEN: FeedNoticeDoc = FeedNoticeDoc {
    state: "NoMessageSeen",
    shown: "FEED <name> NO MESSAGE SEEN - REPORT TO TECHNICIAN",
    means:
        "No framed message is present in the health snapshot; status heartbeats do not imply data.",
    req: "OA-DSP-064",
};
pub const FEED_REJECTED_INPUT: FeedNoticeDoc = FeedNoticeDoc {
    state: "RejectedInput",
    shown: "FEED <name> REJECTED - REPORT TO TECHNICIAN, COUNT <count>",
    means: "Source frames were rejected and the frame reader accepted no message.",
    req: "OA-DSP-064",
};
pub const FEED_CLOCK_MISMATCH: FeedNoticeDoc = FeedNoticeDoc {
    state: "ClockMismatch",
    shown: "FEED <name> CLOCK MISMATCH - REPORT TO TECHNICIAN",
    means: "The latest message timestamp is later than the time it is compared with; or a radar's plots lie ahead of the ADS-B reports (its clock is slow), or all come over 3 s late with too few compared to tell a slow clock from a slow link (so in the first 30 to 60 s of any link over 3 s late). A clock put right loses the line after 1 to 4 minutes over a few aircraft, longer if it is still a third of a second slow, and keeps it while too few plots can be compared; no entry clears it, only a restart of the session. Under the name ADSB, most radars are ahead alike, so the reports' times or those radars' clocks are wrong.",
    req: "OA-DSP-064",
};
pub const FEED_SLOW_AGE_OVERFLOW: FeedNoticeDoc = FeedNoticeDoc {
    state: "SlowAgeOverflow",
    shown: "FEED <name> SLOW >49D - REPORT TO TECHNICIAN",
    means: "A slow feed's age is over the legacy millisecond field: more than 49 days.",
    req: "OA-DSP-064",
};
pub const FEED_LOST_AGE_OVERFLOW: FeedNoticeDoc = FeedNoticeDoc {
    state: "LostAgeOverflow",
    shown: "FEED <name> LOST >49D - REPORT TO TECHNICIAN",
    means: "A lost feed's age is over the legacy millisecond field: more than 49 days.",
    req: "OA-DSP-064",
};
pub const FEED_DISCONNECTED: FeedNoticeDoc = FeedNoticeDoc {
    state: "Disconnected",
    shown: "FEED <name> DISCONNECTED - REPORT TO TECHNICIAN",
    means: "The bridge reports a disconnected or reconnecting transport.",
    req: "OA-DSP-064",
};
pub const FEED_COVERAGE_LIMITED: FeedNoticeDoc = FeedNoticeDoc {
    state: "CoverageLimited",
    shown: "FEED <name> COVERAGE LIMITED - REPORT TO TECHNICIAN",
    means: "Surveillance processing omitted work during the reported interval: a source named here had reports come too late, or more than there was room for, and they were not used, or most of them were passed by newer ones. Under the name BACKLOG reports wait to be used and none is omitted yet.",
    req: "OA-DSP-073",
};
pub const FEED_INVALID_HEALTH: FeedNoticeDoc = FeedNoticeDoc {
    state: "InvalidHealth",
    shown: "FEED <name> HEALTH INCONSISTENT - REPORT TO TECHNICIAN",
    means: "The supplied health evidence is inconsistent.",
    req: "OA-DSP-064",
};
pub const FEED_REGISTRATION_SUSPECT: FeedNoticeDoc = FeedNoticeDoc {
    state: "RegistrationSuspect",
    shown: "REG SUSPECT - REPORT TO TECHNICIAN, <name> <events>",
    means: "A radar's registration is held on its last good estimate because references that disagree with it have orphaned plots into radar-only tracks; events is the count raised.",
    req: "OA-DSP-144",
};
pub const FEED_REGISTRATION_NOT_CONVERGING: FeedNoticeDoc = FeedNoticeDoc {
    state: "RegistrationNotConverging",
    shown: "REG NOT CONVERGING - REPORT TO TECHNICIAN, <name> <events>",
    means: "A radar has taken no ADS-B reference though its prior has widened to its largest; events is the count raised.",
    req: "OA-DSP-144",
};
pub const FEED_REGISTRATION_MORE: FeedNoticeDoc = FeedNoticeDoc {
    state: "RegistrationMore",
    shown: "REG NOTICES +<radars> MORE RADARS - REPORT TO TECHNICIAN",
    means: "More radars have a registration notice than the feed lines have room for; radars is how many are not named.",
    req: "OA-DSP-144",
};
pub const FEED_NOTICES_MORE: FeedNoticeDoc = FeedNoticeDoc {
    state: "NoticesMore",
    shown: "MORE NOTICES - REPORT TO TECHNICIAN, COUNT <notices>",
    means: "More kinds of notice (lost radars, sources losing reports, wrong clocks, reports waiting, registration) have something to say than the feed lines have room for; notices is how many of the kinds without a line there are.",
    req: "OA-DSP-144",
};
/// Every notice of a feed that is not live, in the order of the [`FeedState`] variants; a live feed
/// has none.
pub const FEED_NOTICES: [FeedNoticeDoc; 14] = [
    FEED_SLOW,
    FEED_LOST,
    FEED_NO_MESSAGE_SEEN,
    FEED_REJECTED_INPUT,
    FEED_CLOCK_MISMATCH,
    FEED_SLOW_AGE_OVERFLOW,
    FEED_LOST_AGE_OVERFLOW,
    FEED_DISCONNECTED,
    FEED_COVERAGE_LIMITED,
    FEED_INVALID_HEALTH,
    FEED_REGISTRATION_SUSPECT,
    FEED_REGISTRATION_NOT_CONVERGING,
    FEED_REGISTRATION_MORE,
    FEED_NOTICES_MORE,
];

/// The banner line of a feed that is not live (empty for a live one).
pub fn feed_line(b: &mut TextBuf, f: &FeedStatus) {
    text_clear(b);
    let (word, age_ms) = match f.state {
        FeedState::Live => return,
        FeedState::Slow { age_ms } => (" SLOW - REPORT TO TECHNICIAN, AGE ", Some(age_ms)),
        FeedState::Lost { age_ms } => (" LOST - REPORT TO TECHNICIAN, AGE ", Some(age_ms)),
        FeedState::NoMessageSeen => (" NO MESSAGE SEEN - REPORT TO TECHNICIAN", None),
        FeedState::RejectedInput { count } => {
            text_push_str(b, "FEED ");
            text_push_str(b, text_of(&f.name));
            text_push_str(b, " REJECTED - REPORT TO TECHNICIAN, COUNT ");
            push_capped(b, count, SHOW_MAX);
            return;
        }
        FeedState::ClockMismatch => (" CLOCK MISMATCH - REPORT TO TECHNICIAN", None),
        FeedState::SlowAgeOverflow => (" SLOW >49D - REPORT TO TECHNICIAN", None),
        FeedState::LostAgeOverflow => (" LOST >49D - REPORT TO TECHNICIAN", None),
        FeedState::Disconnected => (" DISCONNECTED - REPORT TO TECHNICIAN", None),
        FeedState::CoverageLimited => (" COVERAGE LIMITED - REPORT TO TECHNICIAN", None),
        FeedState::InvalidHealth => (" HEALTH INCONSISTENT - REPORT TO TECHNICIAN", None),
        FeedState::RegistrationSuspect { events } => {
            text_push_str(b, "REG SUSPECT - REPORT TO TECHNICIAN, ");
            text_push_str(b, text_of(&f.name));
            text_push_str(b, " ");
            push_capped(b, events, SHOW_MAX);
            return;
        }
        FeedState::RegistrationNotConverging { events } => {
            text_push_str(b, "REG NOT CONVERGING - REPORT TO TECHNICIAN, ");
            text_push_str(b, text_of(&f.name));
            text_push_str(b, " ");
            push_capped(b, events, SHOW_MAX);
            return;
        }
        FeedState::RegistrationMore { radars } => {
            text_push_str(b, "REG NOTICES +");
            push_capped(b, radars, SHOW_MAX);
            text_push_str(b, " MORE RADARS - REPORT TO TECHNICIAN");
            return;
        }
        FeedState::NoticesMore { notices } => {
            text_push_str(b, "MORE NOTICES - REPORT TO TECHNICIAN, COUNT ");
            push_capped(b, notices, SHOW_MAX);
            return;
        }
    };
    text_push_str(b, "FEED ");
    text_push_str(b, text_of(&f.name));
    text_push_str(b, word);
    if let Some(age_ms) = age_ms {
        push_tenths(b, i64::from(age_ms) * 1_000_000);
    }
}

/// The banner line of a frozen picture.
pub fn frozen_line(b: &mut TextBuf, age_ns: Option<i64>) {
    text_clear(b);
    match age_ns {
        Some(a) => {
            text_push_str(b, "PICTURE FROZEN - REPORT TO TECHNICIAN, AGE ");
            push_tenths(b, a);
        }
        None => text_push_str(b, "PICTURE FROZEN, NO TRACK UPDATE - REPORT TO TECHNICIAN"),
    }
}

/// The label of an inhibition area.
pub fn inhibit_label(b: &mut TextBuf, i: &Inhibition) {
    text_clear(b);
    text_push_str(b, net_name(i.net));
    if i.end_ns == OPEN_END {
        // No clock ends it: it stays until it is removed.
        text_push_str(b, " NO END BY ");
    } else {
        text_push_str(b, " UNTIL ");
        let (y, mo, d, h, mi) = utc_parts(i.end_ns);
        push_signed(b, y);
        text_push_char(b, b'-');
        push_dec2(b, mo);
        text_push_char(b, b'-');
        push_dec2(b, d);
        text_push_char(b, b' ');
        push_dec2(b, h);
        text_push_char(b, b':');
        push_dec2(b, mi);
        text_push_str(b, "Z BY ");
    }
    text_push_str(b, text_of(&i.author));
    text_push_str(b, ": ");
    let reason = text_of(&i.reason);
    text_push_str(b, reason.get(..LABEL_REASON_CHARS).unwrap_or(reason));
}

fn px(n: i32) -> i32 {
    n.saturating_mul(16)
}

/// The banner's lines in priority order, and how many there are.
// A7.2: cold struct, size guard waived (one per frame, on the stack).
struct Banner {
    lines: [TextBuf; MAX_BANNER_LINES],
    kinds: [BannerKind; MAX_BANNER_LINES],
    n: usize,
}

/// What a line of the banner is about: the engine's ranking of the standing statuses is the order
/// of the lines, and the kind says what each one is, so a display that is not this one's picture
/// can key on it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BannerKind {
    /// The picture is frozen.
    Frozen,
    /// The newest update is dated after now.
    TimeInconsistent,
    /// The safety record has lost something.
    Record,
    /// A net that is not plainly running.
    Net(NetId),
    /// The other degradations of a net.
    NetAlso(NetId),
    /// The conflict probe left pairs unevaluated.
    ProbeDegraded,
    /// Special-use volumes not loaded or held inactive.
    ProbeSua,
    /// A feed that is not live; the index into the feeds given.
    Feed(u8),
    /// Inhibition areas that could not be drawn.
    InhibitionAreas,
    /// A line only the drawn picture has: states left out for room, targets under the banner,
    /// a display error.
    Layout,
}

impl Banner {
    fn new() -> Self {
        Banner {
            lines: [text_new(); MAX_BANNER_LINES],
            kinds: [BannerKind::Layout; MAX_BANNER_LINES],
            n: 0,
        }
    }
}

fn banner_add(b: &mut Banner, tb: &TextBuf, kind: BannerKind, st: &mut SafetyStats) {
    if let Some((slot, k)) = b.lines.get_mut(b.n).zip(b.kinds.get_mut(b.n)) {
        *slot = *tb;
        *k = kind;
        b.n += 1;
        if text_clipped(tb) {
            st.text_clipped += 1;
        }
    }
}

/// Inserts `tb` at line `at` (or at the end), shifting the rest down.
fn banner_insert(b: &mut Banner, at: usize, tb: &TextBuf, kind: BannerKind, st: &mut SafetyStats) {
    if b.n >= MAX_BANNER_LINES {
        return;
    }
    let at = usize::min(at, b.n);
    b.lines.copy_within(at..b.n, at + 1);
    b.kinds.copy_within(at..b.n, at + 1);
    if let Some((slot, k)) = b.lines.get_mut(at).zip(b.kinds.get_mut(at)) {
        *slot = *tb;
        *k = kind;
        b.n += 1;
        if text_clipped(tb) {
            st.text_clipped += 1;
        }
    }
}

/// True for a function this build does not implement and that has never reported: its normal
/// state, which belongs on the `NOT PROVIDED` line and not in a banner row. A net with an
/// inhibition in force is a real condition and keeps its row.
fn is_not_provided(s: &NetStatus) -> bool {
    matches!(s.net, NetId::AreaProximity | NetId::ApproachPath)
        && matches!(
            s.state,
            NetState::Unavailable {
                reason: Reason::NeverReported
            }
        )
        && s.inhibitions == 0
}

/// Severity class of a net row: 0 unavailable, 1 degraded, 2 anything else.
fn net_rank(s: &NetStatus) -> u8 {
    match s.state {
        NetState::Unavailable { .. } => 0,
        NetState::Degraded { .. } => 1,
        _ => 2,
    }
}

/// The net lines for every net that is not plainly running, most severe class first and in net
/// order within a class. Returns the bit set (by [`net_index`]) of the functions not provided,
/// which take no row.
fn collect_nets(
    b: &mut Banner,
    tb: &mut TextBuf,
    s: &BannerInputs<'_>,
    st: &mut SafetyStats,
) -> u8 {
    let statuses = net_statuses(s.states, s.inhibits, s.now_ns);
    let mut missing = 0u8;
    for ns in statuses.iter().filter(|ns| is_not_provided(ns)) {
        missing |= 1 << net_index(ns.net);
    }
    for rank in 0..=2u8 {
        for ns in statuses
            .iter()
            .filter(|ns| status_needs_banner(ns) && !is_not_provided(ns) && net_rank(ns) == rank)
        {
            net_line(tb, ns);
            banner_add(b, tb, BannerKind::Net(ns.net), st);
            st.nets_shown += 1;
            if net_also_line(tb, ns) {
                banner_add(b, tb, BannerKind::NetAlso(ns.net), st);
            }
        }
    }
    missing
}

/// The fixed status line naming the functions this build does not provide.
fn not_provided_line(tb: &mut TextBuf, missing: u8) {
    text_clear(tb);
    text_push_str(tb, "NOT PROVIDED - REPORT TO TECHNICIAN: ");
    let mut any = false;
    for net in NETS {
        if missing & (1 << net_index(net)) != 0 {
            if any {
                text_push_str(tb, ", ");
            }
            text_push_str(tb, net_name(net));
            any = true;
        }
    }
}

/// The most characters the `NOT PROVIDED` line holds: both functions a build can leave out named,
/// `NOT PROVIDED - REPORT TO TECHNICIAN: AREA PROXIMITY, APPROACH PATH`, 66.
pub(crate) fn not_provided_max_chars() -> usize {
    let mut tb = text_new();
    // The two bits differ, so a sum sets both; unlike `|`, a changed operator here changes the line.
    let both = (1u8 << net_index(NetId::AreaProximity)) + (1u8 << net_index(NetId::ApproachPath));
    not_provided_line(&mut tb, both);
    text_str(&tb).len()
}

/// Where a status note sits. With the reserved status header it shares the strip's data-block
/// notice row (size 7, right of the longest notice text, so nothing in the strip is covered and no
/// map symbol or data block is under it). Otherwise it sits at the bottom of the frame at size 12:
/// the same left margin and distance from the bottom as the traffic notices, two notice rows above
/// them so that a `TARGETS NOT DRAWN` notice never lands on it.
pub const NOTE_SIZE: u8 = 12;
pub const STRIP_NOTE_SIZE: u8 = 7;
/// Gap between the longest data-block notice and the `NOT PROVIDED` line in the strip.
const STRIP_NOTE_GAP_PX: i32 = 6;
const NOTE_X: i32 = 8;
const NOTE_FROM_BOTTOM: i32 = 22;
const NOTE_PITCH: i32 = 14;
pub(crate) const NOT_PROVIDED_ROW: i32 = 2;
/// The data-age line sits one row above the stamp line at the bottom right.
const DATA_AGE_ROW: i32 = 1;

/// How the safety text is placed and sized: in the strip's reserved header or not, and the text
/// sizes. A7.2: cold, one per build.
#[derive(Clone, Copy)]
struct View<'a> {
    reserved_header: bool,
    sizes: &'a TextSizes,
}

/// The y of note row `row` (0 is the bottom one) for notes drawn at `size`, 1/16 pixel: the
/// distance from the bottom and the row pitch both follow the size ([`follow_size`] from
/// [`NOTE_SIZE`]).
fn note_y(proj: &Projection, row: i32, size: u8) -> Result<i32, DisplayError> {
    let from_bottom = note_from_bottom(row, size)?;
    Ok(px(i32::try_from(proj.height).unwrap_or(i32::MAX)).saturating_sub(px(from_bottom)))
}

/// The distance of note row `row` from the frame bottom, pixels, for notes drawn at `size`.
pub(crate) fn note_from_bottom(row: i32, size: u8) -> Result<i32, DisplayError> {
    let follow = |base: i32| {
        u32::try_from(base)
            .ok()
            .and_then(|b| follow_size(b, NOTE_SIZE, size))
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(DisplayError::BadView("safety note row position overflows"))
    };
    Ok(follow(NOTE_FROM_BOTTOM)?.saturating_add(row.saturating_mul(follow(NOTE_PITCH)?)))
}

/// The y of the strip's data-block notice row, in 1/16 pixel.
fn strip_note_y(sizes: &TextSizes) -> Result<i32, DisplayError> {
    let row = regional_status_plan_with(sizes)?
        .row(StatusStripRow::DataBlockOmitted)
        .ok_or(DisplayError::BadView(
            "data-block notice row is unavailable",
        ))?;
    Ok(px(row.y_px()))
}

/// The x, 1/16 pixel, where the `NOT PROVIDED` line starts in the strip: clear of the longest
/// data-block notice the strip can carry.
fn strip_not_provided_x(sizes: &TextSizes) -> Result<i32, DisplayError> {
    let plan = regional_status_plan_with(sizes)?;
    let row = plan
        .row(StatusStripRow::DataBlockOmitted)
        .ok_or(DisplayError::BadView(
            "data-block notice row is unavailable",
        ))?;
    let longest = crate::core::status_strip::data_block_notice_text(MAX_TARGETS)?;
    let clear = row.bounds_for(text_str(&longest))?.x1;
    Ok(px(clear.saturating_add(STRIP_NOTE_GAP_PX)))
}

/// Draws the `NOT PROVIDED` line for the functions in `missing` (nothing when there are none).
fn draw_not_provided(
    l: &mut DisplayList,
    proj: &Projection,
    tb: &mut TextBuf,
    missing: u8,
    st: &mut SafetyStats,
    view: View<'_>,
) -> Result<(), DisplayError> {
    if missing == 0 {
        return Ok(());
    }
    // The line is at most 66 bytes and a text holds 128, so it is never clipped.
    not_provided_line(tb, missing);
    st.not_provided = missing.count_ones();
    let (at, size) = if view.reserved_header {
        (
            (strip_not_provided_x(view.sizes)?, strip_note_y(view.sizes)?),
            view.sizes.strip_note,
        )
    } else {
        (
            (px(NOTE_X), note_y(proj, NOT_PROVIDED_ROW, view.sizes.note)?),
            view.sizes.note,
        )
    };
    push_text(
        l,
        at,
        size,
        ALIGN_LEFT,
        palette::TEXT,
        LAYER_STATUS_NOTE,
        text_str(tb),
    )
}

/// Bytes the data-age line can take.
pub const DATA_AGE_TEXT_BYTES: usize = 40;

/// Appends `hh:mm:ss` (UTC) of a time in nanoseconds since the epoch.
fn push_clock(b: &mut TextBuf, ns: i64) {
    let secs = i64::rem_euclid(i64::div_euclid(ns, 1_000_000_000), 86_400);
    push_dec2(b, u8::try_from(secs / 3600).unwrap_or(0));
    text_push_char(b, b':');
    push_dec2(b, u8::try_from(secs % 3600 / 60).unwrap_or(0));
    text_push_char(b, b':');
    push_dec2(b, u8::try_from(secs % 60).unwrap_or(0));
}

/// The data-age line: `DATA hh:mm:ss AGE n S` (whole seconds, rounded down), `AGE --` when the
/// data is dated after now, `DATA NONE` when there has been no update.
pub fn data_age_line(b: &mut TextBuf, data_ns: Option<i64>, now_ns: i64) {
    text_clear(b);
    text_push_str(b, "DATA ");
    let Some(t) = data_ns else {
        text_push_str(b, "NONE");
        return;
    };
    push_clock(b, t);
    text_push_str(b, " AGE ");
    if t > now_ns {
        text_push_str(b, "--");
    } else {
        push_capped(
            b,
            (now_ns.saturating_sub(t) / 1_000_000_000) as u64,
            SHOW_MAX,
        );
        text_push_str(b, " S");
    }
}

/// True when the data age is in the alert colour: no update at all, an update dated after now,
/// or an age at or over the frozen limit (one nanosecond under it is not).
pub fn data_age_alert(data_ns: Option<i64>, now_ns: i64, frozen_limit_ns: i64) -> bool {
    picture_state(data_ns, now_ns, frozen_limit_ns) != PictureState::Fresh
}

/// Whether the picture is current: the one decision the banner's frozen line, the data-age
/// colour and the presentation frame's frozen status all read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureState {
    /// The newest track update is under the limit old.
    Fresh,
    /// The newest update is at least the limit old (one nanosecond under it is not), or there has
    /// been none; `age_ns` is its age, `None` for none.
    Frozen { age_ns: Option<i64> },
    /// The newest update is dated after now: the clock or the data is wrong, never "fresh".
    TimeInconsistent,
}

/// The state of the picture at `now_ns` given the time of the newest track update.
pub fn picture_state(newest_ns: Option<i64>, now_ns: i64, frozen_limit_ns: i64) -> PictureState {
    match newest_ns {
        Some(t) if t > now_ns => PictureState::TimeInconsistent,
        newest => {
            let age = newest.map(|t| now_ns.saturating_sub(t));
            if age.is_none_or(|a| a >= frozen_limit_ns) {
                PictureState::Frozen { age_ns: age }
            } else {
                PictureState::Fresh
            }
        }
    }
}

/// Draws the data time and its age against the session clock: at the right of the strip's
/// data-block notice row when `reserved_header` is set, else at the bottom right of the frame,
/// above the stamp line. The age is in the alert colour when it is at or over `frozen_limit_ns`
/// (the same test as the `PICTURE FROZEN` banner line, which then also applies). Returns whether
/// it was drawn in the alert colour. The limit must be positive.
pub fn build_data_age(
    l: &mut DisplayList,
    proj: &Projection,
    data_ns: Option<i64>,
    now_ns: i64,
    frozen_limit_ns: i64,
    reserved_header: bool,
) -> Result<bool, DisplayError> {
    build_data_age_with(
        l,
        proj,
        data_ns,
        now_ns,
        frozen_limit_ns,
        reserved_header,
        &TEXT_SIZES_TODAY,
    )
}

/// [`build_data_age`] with the line drawn at `sizes.note` (`sizes.strip_note` in the strip).
pub fn build_data_age_with(
    l: &mut DisplayList,
    proj: &Projection,
    data_ns: Option<i64>,
    now_ns: i64,
    frozen_limit_ns: i64,
    reserved_header: bool,
    sizes: &TextSizes,
) -> Result<bool, DisplayError> {
    if frozen_limit_ns <= 0 {
        return Err(DisplayError::BadView("frozen limit must be positive"));
    }
    let mut tb = text_new();
    data_age_line(&mut tb, data_ns, now_ns);
    if text_clipped(&tb) {
        return Err(DisplayError::BadView("data age text is clipped"));
    }
    let alert = data_age_alert(data_ns, now_ns, frozen_limit_ns);
    let right = px(i32::try_from(proj.width).unwrap_or(i32::MAX)).saturating_sub(px(NOTE_X));
    let (at, size) = if reserved_header {
        ((right, strip_note_y(sizes)?), sizes.strip_note)
    } else {
        ((right, note_y(proj, DATA_AGE_ROW, sizes.note)?), sizes.note)
    };
    push_text(
        l,
        at,
        size,
        ALIGN_RIGHT,
        if alert { palette::ALERT } else { palette::TEXT },
        LAYER_STATUS_NOTE,
        text_str(&tb),
    )?;
    Ok(alert)
}

/// The text shown over the scope when surveillance is lost.
pub const SURVEILLANCE_LOST_TEXT: &str = "SURVEILLANCE LOST";
/// Its size: three times the 8 px safety-row text, more than three times the 7 px mode row.
pub const SURVEILLANCE_LOST_SIZE: u8 = 24;

/// The step line drawn directly under the word: what to do when surveillance is lost.
pub const SURVEILLANCE_LOST_STEP: &str = "REPORT TO TECHNICIAN";
/// Pixels between the word's anchor box (its top plus its size) and the top of the step line.
pub const SURVEILLANCE_LOST_STEP_GAP_PX: i32 = 7;

/// The height of the word and its step line as one unit, pixels: the word's size, the gap and the
/// step line's size (`sizes.banner`).
pub fn surveillance_lost_unit_height_px(sizes: &TextSizes) -> i32 {
    i32::from(sizes.surveillance_lost) + SURVEILLANCE_LOST_STEP_GAP_PX + i32::from(sizes.banner)
}

/// Draws [`SURVEILLANCE_LOST_TEXT`] at [`SURVEILLANCE_LOST_SIZE`] in the alert colour, centred in
/// the scope area (below the reserved top band), with [`SURVEILLANCE_LOST_STEP`] directly under it
/// at the banner's size, centred under the word in the same colour. Refused, drawing nothing, when
/// the word is wider than the frame.
pub fn build_surveillance_lost(l: &mut DisplayList, proj: &Projection) -> Result<(), DisplayError> {
    build_surveillance_lost_with(l, proj, &TEXT_SIZES_TODAY)
}

/// [`build_surveillance_lost`] with the word drawn at `sizes.surveillance_lost`.
pub fn build_surveillance_lost_with(
    l: &mut DisplayList,
    proj: &Projection,
    sizes: &TextSizes,
) -> Result<(), DisplayError> {
    build_surveillance_lost_clear_of(l, proj, sizes, None)
}

/// [`build_surveillance_lost_with`] with the word's top `clear_top_px` pixels from the top of the
/// frame: a caller whose rows the centred word would cover moves it below them. With none, or
/// where the word doesn't fit below that line, it's centred as before: it's never left out, and
/// a small frame never costs the controller the picture.
pub fn build_surveillance_lost_clear_of(
    l: &mut DisplayList,
    proj: &Projection,
    sizes: &TextSizes,
    clear_top_px: Option<i32>,
) -> Result<(), DisplayError> {
    let size = sizes.surveillance_lost;
    let width_px = i64::from(text_width_units(SURVEILLANCE_LOST_TEXT.len())) * i64::from(size)
        / i64::from(CAP_HEIGHT);
    if width_px > i64::from(proj.width) || proj.height <= proj.top_inset {
        return Err(DisplayError::BadView(
            "surveillance lost text does not fit the scope",
        ));
    }
    let centre_x = i32::try_from(proj.width / 2).unwrap_or(i32::MAX);
    let centre_y =
        i32::try_from((u64::from(proj.top_inset) + u64::from(proj.height)) / 2).unwrap_or(i32::MAX);
    let centred_top = centre_y.saturating_sub(i32::from(size) / 2);
    // The word keeps its centred place; a caller's clear line moves the word and its step line as
    // one unit, and only when the whole unit fits above the frame's foot.
    let top = match clear_top_px {
        Some(t)
            if i64::from(t) + i64::from(surveillance_lost_unit_height_px(sizes))
                <= i64::from(proj.height) =>
        {
            t
        }
        _ => centred_top,
    };
    push_text(
        l,
        (px(centre_x), px(top)),
        size,
        ALIGN_CENTRE,
        palette::ALERT,
        LAYER_BANNER,
        SURVEILLANCE_LOST_TEXT,
    )?;
    push_text(
        l,
        (
            px(centre_x),
            px(top
                .saturating_add(i32::from(size))
                .saturating_add(SURVEILLANCE_LOST_STEP_GAP_PX)),
        ),
        sizes.banner,
        ALIGN_CENTRE,
        palette::ALERT,
        LAYER_BANNER,
        SURVEILLANCE_LOST_STEP,
    )
}

#[derive(Clone, Copy)]
struct BannerLayout {
    x_px: i32,
    size: u8,
    pad: i32,
    top_px: i32,
    fit: usize,
    /// Line pitch of the free-standing banner, pixels.
    pitch: i32,
    rows: Option<[StatusStripPlacement; 2]>,
}

/// Selects the reserved header band only for an explicit caller opt-in.
fn banner_layout(proj: &Projection, view: View<'_>) -> Result<BannerLayout, DisplayError> {
    if view.reserved_header {
        let plan = regional_status_plan_with(view.sizes)?;
        let first = plan
            .row(StatusStripRow::Safety(0))
            .ok_or(DisplayError::BadView("regional safety row is unavailable"))?;
        let second = plan
            .row(StatusStripRow::Safety(1))
            .ok_or(DisplayError::BadView("regional safety row is unavailable"))?;
        let first_bounds = first.reserved_bounds();
        let pad = first
            .x_px()
            .checked_sub(first_bounds.x0)
            .ok_or(DisplayError::BadView("regional safety padding is invalid"))?;
        return Ok(BannerLayout {
            x_px: first.x_px(),
            size: first.size(),
            pad,
            top_px: first.y_px(),
            fit: 2,
            pitch: BANNER_PITCH,
            rows: Some([first, second]),
        });
    }
    let strip = legend_strip_px(view.sizes)?;
    let follow = |base: u32, base_size: u8, size: u8| {
        follow_size(base, base_size, size)
            .and_then(|v| i32::try_from(v).ok())
            .ok_or(DisplayError::BadView("safety banner layout overflows"))
    };
    let pitch = follow(BANNER_PITCH as u32, BANNER_SIZE, view.sizes.banner)?;
    // Room kept for the two traffic notice rows: the top of the second one, plus its height.
    let notice = view.sizes.traffic_notice;
    let reserve = follow(
        crate::core::traffic::NOTICE_FROM_BOTTOM as u32,
        crate::core::traffic::NOTICE_SIZE,
        notice,
    )?
    .saturating_add(follow(
        crate::core::traffic::NOTICE_PITCH as u32,
        crate::core::traffic::NOTICE_SIZE,
        notice,
    )?)
    .saturating_add(i32::from(notice));
    let free =
        i64::from(proj.height) - i64::from(proj.top_inset.max(strip)) - 8 - i64::from(reserve);
    Ok(BannerLayout {
        x_px: BANNER_X,
        size: view.sizes.banner,
        pad: BANNER_PAD,
        top_px: i32::try_from(i64::from(proj.top_inset.max(strip)) + 8).unwrap_or(i32::MAX),
        fit: usize::try_from((free / i64::from(pitch)).max(1)).unwrap_or(1),
        pitch,
        rows: None,
    })
}

/// The box of `n` lines whose widest has `widest_units` grid units, 1/16 pixel: left, top, right,
/// bottom.
fn box_of(n: usize, widest_units: i32, layout: BannerLayout) -> (i32, i32, i32, i32) {
    let w = i32::try_from(i64::from(widest_units) * i64::from(layout.size) / i64::from(CAP_HEIGHT))
        .unwrap_or(i32::MAX);
    let rows = i32::try_from(n).unwrap_or(i32::MAX);
    let x0 = px(layout.x_px - layout.pad);
    let (y0, y1) = if let Some(rows) = layout.rows {
        let first = rows.first().map(StatusStripPlacement::reserved_bounds);
        let last = rows
            .get(n.saturating_sub(1))
            .map(StatusStripPlacement::reserved_bounds);
        match (first, last) {
            (Some(first), Some(last)) => (px(first.y0), px(last.y1.saturating_sub(1))),
            _ => (px(layout.top_px), px(layout.top_px)),
        }
    } else {
        let top = px(layout.top_px).saturating_sub(px(layout.pad));
        let bottom = top.saturating_add(px(rows
            .saturating_mul(layout.pitch)
            .saturating_add(layout.pad)));
        (top, bottom)
    };
    (
        x0,
        y0,
        x0.saturating_add(px(w.saturating_add(2 * layout.pad))),
        y1,
    )
}

fn widest(b: &Banner) -> i32 {
    b.lines
        .iter()
        .take(b.n)
        .map(|t| text_width_units(text_str(t).len()))
        .max()
        .unwrap_or(0)
}

/// Targets whose symbol is under the box (opaque, so they are hidden by it).
fn targets_under(set: &TargetSet, proj: &Projection, bx: (i32, i32, i32, i32)) -> u32 {
    targets_under_two(set, proj, bx, bx).0
}

/// [`targets_under`] for two boxes at once, each target projected once: the counts under `first`
/// and under `second`.
fn targets_under_two(
    set: &TargetSet,
    proj: &Projection,
    first: (i32, i32, i32, i32),
    second: (i32, i32, i32, i32),
) -> (u32, u32) {
    let c = targets_columns(set);
    let screen = crate::core::traffic::targets_screen(set, proj);
    let inside = |bx: (i32, i32, i32, i32), (x, y): (i32, i32)| {
        x >= bx.0 && x <= bx.2 && y >= bx.1 && y <= bx.3
    };
    let (mut under_first, mut under_second) = (0usize, 0usize);
    for (i, (&la, &lo)) in c.lat_e7.iter().zip(c.lon_e7).enumerate() {
        if let crate::core::traffic::MapPos::On(point) =
            crate::core::traffic::target_map_position(screen, proj, i, la, lo)
        {
            under_first += usize::from(inside(first, point));
            under_second += usize::from(inside(second, point));
        }
    }
    (
        u32::try_from(under_first).unwrap_or(u32::MAX),
        u32::try_from(under_second).unwrap_or(u32::MAX),
    )
}

/// Clamps the banner to the frame, counts what the box hides and draws it.
fn banner_draw(
    l: &mut DisplayList,
    proj: &Projection,
    b: &mut Banner,
    tb: &mut TextBuf,
    targets: &TargetSet,
    st: &mut SafetyStats,
    view: View<'_>,
) -> Result<(), DisplayError> {
    let layout = banner_layout(proj, view)?;
    let fit = layout.fit;
    if b.n > fit {
        // The last visible line says how many states are not shown: never silent.
        let hidden = b.n - (fit - 1);
        b.n = fit - 1;
        more_states_line(tb, u32::try_from(hidden).unwrap_or(u32::MAX));
        banner_add(b, tb, BannerKind::Layout, st);
        st.banner_hidden = u32::try_from(hidden).unwrap_or(u32::MAX);
    }
    if b.n == 0 {
        return Ok(());
    }
    // Targets under the box, counted against the box with the counting line itself.
    // The box of the banner as it stands is counted in the same pass: it is the final box unless
    // the counting line is added, which is when it is counted again.
    let (under, under_as_is) = targets_under_two(
        targets,
        proj,
        box_of(b.n + 1, widest(b).max(text_width_units(30)), layout),
        box_of(b.n, widest(b), layout),
    );
    if under > 0 && b.n < fit {
        targets_under_line(tb, under);
        banner_add(b, tb, BannerKind::Layout, st);
        st.targets_under_banner = targets_under(targets, proj, box_of(b.n, widest(b), layout));
    } else {
        st.targets_under_banner = under_as_is;
    }
    st.banner_lines = u32::try_from(b.n).unwrap_or(u32::MAX);
    let (x0, y0, x1, y1) = box_of(b.n, widest(b), layout);
    push_rect(l, (x0, y0), (x1, y1), palette::BACKGROUND, LAYER_BANNER_BG)?;
    for (p, q) in [
        ((x0, y0), (x1, y0)),
        ((x1, y0), (x1, y1)),
        ((x1, y1), (x0, y1)),
        ((x0, y1), (x0, y0)),
    ] {
        push_line(l, p, q, palette::ALERT, LAYER_BANNER)?;
    }
    let mut y = layout.top_px;
    for (index, t) in b.lines.iter().take(b.n).enumerate() {
        let (x, row_y) = if let Some(rows) = layout.rows {
            let row = rows
                .get(index)
                .ok_or(DisplayError::BadView("regional safety row count exceeded"))?;
            row.bounds_for(text_str(t))?;
            (row.x_px(), row.y_px())
        } else {
            (layout.x_px, y)
        };
        push_text(
            l,
            (px(x), px(row_y)),
            layout.size,
            ALIGN_LEFT,
            palette::ALERT,
            LAYER_BANNER,
            text_str(t),
        )?;
        y = y.saturating_add(layout.pitch);
    }
    Ok(())
}

/// The line for the losses the safety record has suffered: events, suppressions, expiries waiting,
/// refused reports and clipped texts. Empty (and false) when there are none.
fn record_line(tb: &mut TextBuf, s: &BannerInputs<'_>, clipped: u32) -> bool {
    record_line_counts(
        tb,
        events_overflow(s.inhibits),
        suppressed_overflow(s.inhibits),
        inhibits_expired_waiting(s.inhibits, s.now_ns),
        state_rejected(s.states),
        clipped,
    )
}

fn record_line_counts(
    tb: &mut TextBuf,
    events: u64,
    suppressions: u64,
    expired: u32,
    rejected: u32,
    clipped: u32,
) -> bool {
    text_clear(tb);
    text_push_str(tb, "SAFETY RECORD INCOMPLETE - REPORT TO TECHNICIAN:");
    let parts = [
        (" EVT ", events),
        (" SUPP ", suppressions),
        (" EXP ", u64::from(expired)),
        (" REJ ", u64::from(rejected)),
        (" CLIP ", u64::from(clipped)),
    ];
    let mut any = false;
    for (name, n) in parts {
        if n > 0 {
            text_push_str(tb, if any { "," } else { "" });
            text_push_str(tb, name);
            push_capped(tb, n, SHOW_MAX);
            any = true;
        }
    }
    any
}

fn picture_time_inconsistent_line(tb: &mut TextBuf) {
    text_clear(tb);
    text_push_str(tb, "PICTURE TIME INCONSISTENT - REPORT TO TECHNICIAN");
}

fn inhibition_areas_line(tb: &mut TextBuf, count: u32) {
    text_clear(tb);
    text_push_str(tb, "INHIBITION AREAS NOT DRAWN - REPORT TO TECHNICIAN: ");
    text_push_dec(tb, u64::from(count), 0);
}

fn targets_under_line(tb: &mut TextBuf, count: u32) {
    text_clear(tb);
    text_push_str(tb, "TARGETS UNDER BANNER - REPORT TO TECHNICIAN: ");
    push_capped(tb, u64::from(count), SHOW_MAX);
}

fn more_states_line(tb: &mut TextBuf, count: u32) {
    text_clear(tb);
    text_push_char(tb, b'+');
    text_push_dec(tb, u64::from(count), 0);
    text_push_str(tb, " MORE STATES NOT SHOWN - REPORT TO TECHNICIAN");
}

/// The banner line of a conflict probe cycle that left pairs unevaluated, or false (and an empty
/// line) when it left none: `PROBE DEGRADED: 37 PAIRS NOT EVALUATED`.
pub fn probe_degraded_line(tb: &mut TextBuf, probe: &ProbeBanner) -> bool {
    text_clear(tb);
    if probe.pairs_not_evaluated == 0 {
        return false;
    }
    text_push_str(tb, "PROBE DEGRADED - REPORT TO TECHNICIAN: ");
    push_capped(tb, u64::from(probe.pairs_not_evaluated), SHOW_MAX);
    text_push_str(
        tb,
        if probe.pairs_not_evaluated == 1 {
            " PAIR NOT EVALUATED"
        } else {
            " PAIRS NOT EVALUATED"
        },
    );
    true
}

/// The banner line of special-use volumes that were not loaded and areas held inactive, or false
/// (and an empty line) when there are none: `PROBE: SUA NOT LOADED (3)`, `PROBE: SUA INACTIVE (2)`
/// or `PROBE: SUA NOT LOADED (3) INACTIVE (2)`.
pub fn probe_sua_line(tb: &mut TextBuf, probe: &ProbeBanner) -> bool {
    text_clear(tb);
    if probe.sua_not_loaded == 0 && probe.sua_inactive == 0 {
        return false;
    }
    text_push_str(tb, "PROBE: SUA");
    if probe.sua_not_loaded > 0 {
        text_push_str(tb, " NOT LOADED - REPORT TO TECHNICIAN (");
        push_capped(tb, u64::from(probe.sua_not_loaded), SHOW_MAX);
        text_push_char(tb, b')');
    }
    if probe.sua_inactive > 0 {
        text_push_str(tb, " INACTIVE (");
        push_capped(tb, u64::from(probe.sua_inactive), SHOW_MAX);
        text_push_char(tb, b')');
    }
    true
}

fn safety_display_error_line(tb: &mut TextBuf, error: &DisplayError) {
    text_clear(tb);
    text_push_str(tb, "SAFETY DISPLAY ERROR - REPORT TO TECHNICIAN: ");
    text_push_dec(tb, error_code(error), 0);
}

fn reserved_text_right(row: StatusStripPlacement, text: &TextBuf) -> Result<u32, DisplayError> {
    if text_clipped(text) {
        return Err(DisplayError::BadView("reserved safety text is clipped"));
    }
    let bounds = row.bounds_for(text_str(text))?;
    u32::try_from(bounds.x1).map_err(|_| DisplayError::BadView("safety row right edge is invalid"))
}

/// The probe banner at its widest: both lines at the largest count.
const WIDEST_PROBE: ProbeBanner = ProbeBanner {
    pairs_not_evaluated: u32::MAX,
    sua_not_loaded: u32::MAX,
    sua_inactive: u32::MAX,
};

/// Every degradation and unavailability reason a net line can name, for the reserved-row envelope.
const HEADER_REASONS: [Reason; 16] = [
    Reason::BudgetExceeded,
    Reason::AltimeterRefused,
    Reason::SurveillanceLost,
    Reason::AltitudeMissing,
    Reason::InputMissing,
    Reason::Maintenance,
    Reason::StateStale,
    Reason::NeverReported,
    Reason::TimeInconsistent,
    Reason::SuppressionLogFull,
    Reason::RadiusCapped,
    Reason::DevelopmentParameters,
    Reason::CycleFailed,
    Reason::ObstacleRejected,
    Reason::ObstacleOutOfDate,
    Reason::TerrainNotLoaded,
];

/// Conservative reserved-row formatter envelope, not an observed producer-output maximum.
/// Candidate field combinations are measured with the same renderer row formatter.
pub(crate) fn reserved_header_maximum_width(
    plan: &crate::core::status_strip::RegionalStatusPlan,
) -> Result<u32, DisplayError> {
    let rows = [
        plan.row(StatusStripRow::Safety(0))
            .ok_or(DisplayError::BadView("regional safety row is unavailable"))?,
        plan.row(StatusStripRow::Safety(1))
            .ok_or(DisplayError::BadView("regional safety row is unavailable"))?,
    ];
    let mut maximum = 0;
    let mut text = text_new();
    let mut measure = |candidate: &TextBuf| -> Result<(), DisplayError> {
        for row in rows {
            maximum = maximum.max(reserved_text_right(row, candidate)?);
        }
        Ok(())
    };

    for age in [None, Some(i64::MAX)] {
        frozen_line(&mut text, age);
        measure(&text)?;
    }
    picture_time_inconsistent_line(&mut text);
    measure(&text)?;

    let maximum_inhibitions = u32::try_from(INHIBIT_CAP).map_err(|_| {
        DisplayError::BadView("inhibition cap cannot be represented in safety text")
    })?;
    for net in NETS {
        let inhibited = NetStatus {
            net,
            state: NetState::Inhibited,
            inhibitions: maximum_inhibitions,
            age_ns: Some(i64::MAX),
            also: AlsoReasons::NONE,
        };
        net_line(&mut text, &inhibited);
        measure(&text)?;
        for reason in HEADER_REASONS {
            for area in [Area::Whole, Area::Polygon(u32::MAX)] {
                let degraded = NetStatus {
                    net,
                    state: NetState::Degraded {
                        reason,
                        area,
                        count: u32::MAX,
                    },
                    inhibitions: maximum_inhibitions,
                    age_ns: Some(i64::MAX),
                    also: AlsoReasons::NONE,
                };
                net_line(&mut text, &degraded);
                measure(&text)?;
            }
            let unavailable = NetStatus {
                net,
                state: NetState::Unavailable { reason },
                inhibitions: maximum_inhibitions,
                age_ns: Some(i64::MAX),
                also: AlsoReasons::NONE,
            };
            net_line(&mut text, &unavailable);
            measure(&text)?;
        }
        // The line of the other degradations, with every reason held at the largest count.
        let all = AlsoReasons::of(&REASONS.map(|r| (r, u32::MAX)));
        let also = NetStatus {
            net,
            state: NetState::Running,
            inhibitions: 0,
            age_ns: None,
            also: all,
        };
        net_also_line(&mut text, &also);
        measure(&text)?;
    }

    let feed_name = *b"WWWWWWWW";
    for state in [
        FeedState::Slow { age_ms: u32::MAX },
        FeedState::Lost { age_ms: u32::MAX },
        FeedState::NoMessageSeen,
        FeedState::RejectedInput { count: u64::MAX },
        FeedState::ClockMismatch,
        FeedState::SlowAgeOverflow,
        FeedState::LostAgeOverflow,
        FeedState::Disconnected,
        FeedState::CoverageLimited,
        FeedState::InvalidHealth,
        FeedState::RegistrationSuspect { events: u64::MAX },
        FeedState::RegistrationNotConverging { events: u64::MAX },
        FeedState::RegistrationMore { radars: u64::MAX },
        FeedState::NoticesMore { notices: u64::MAX },
    ] {
        feed_line(
            &mut text,
            &FeedStatus {
                name: feed_name,
                state,
            },
        );
        measure(&text)?;
    }

    record_line_counts(
        &mut text,
        u64::MAX,
        u64::MAX,
        maximum_inhibitions,
        u32::MAX,
        u32::try_from(safety_caps().texts)
            .map_err(|_| DisplayError::BadView("safety text count cannot be represented"))?,
    );
    measure(&text)?;
    inhibition_areas_line(
        &mut text,
        u32::try_from(INHIBIT_CAP).map_err(|_| {
            DisplayError::BadView("inhibition cap cannot be represented in safety text")
        })?,
    );
    measure(&text)?;
    targets_under_line(
        &mut text,
        u32::try_from(MAX_TARGETS).map_err(|_| {
            DisplayError::BadView("target cap cannot be represented in safety text")
        })?,
    );
    measure(&text)?;
    for line in [probe_degraded_line, probe_sua_line] {
        if line(&mut text, &WIDEST_PROBE) {
            measure(&text)?;
        }
    }
    more_states_line(
        &mut text,
        u32::try_from(MAX_BANNER_LINES.saturating_sub(1)).map_err(|_| {
            DisplayError::BadView("banner cap cannot be represented in safety text")
        })?,
    );
    measure(&text)?;
    safety_display_error_line(&mut text, &DisplayError::NoPolyline);
    measure(&text)?;
    Ok(maximum)
}

/// A code for each reason a build can fail, shown on the banner.
fn error_code(e: &DisplayError) -> u64 {
    match e {
        DisplayError::BadView(_) => 1,
        DisplayError::TooLarge { .. } => 2,
        DisplayError::Full { .. } => 3,
        _ => 4,
    }
}

/// What the standing-status lines read: the safety scene without the targets, which only the
/// drawn picture needs.
// A7.2: cold struct, size guard waived (one per frame).
#[derive(Clone, Copy, Debug)]
pub struct BannerInputs<'a> {
    pub states: &'a StateTable,
    pub inhibits: &'a InhibitTable,
    pub now_ns: i64,
    pub feeds: &'a [FeedStatus],
    pub newest_track_ns: Option<i64>,
    pub frozen_limit_ns: i64,
    pub probe: ProbeBanner,
}

impl SafetyScene<'_> {
    /// The part of the scene the status lines read.
    pub fn inputs(&self) -> BannerInputs<'_> {
        BannerInputs {
            states: self.states,
            inhibits: self.inhibits,
            now_ns: self.now_ns,
            feeds: self.feeds,
            newest_track_ns: self.newest_track_ns,
            frozen_limit_ns: self.frozen_limit_ns,
            probe: self.probe,
        }
    }
}

/// The standing-status lines of a frame in the engine's order, with what each is and the
/// accounting the build keeps. The lines the drawn picture adds for want of room (states left
/// out, targets under the banner) are not here: they are facts of one display.
// A7.2: cold struct, size guard waived (one per frame, on the stack).
#[derive(Clone, Copy)]
pub struct StatusLines {
    lines: [TextBuf; MAX_BANNER_LINES],
    kinds: [BannerKind; MAX_BANNER_LINES],
    n: usize,
    /// The bit set (by net index) of the functions not provided, which take no line but are
    /// named by [`not_provided_text`].
    pub not_provided: u8,
    pub stats: SafetyStats,
}

impl StatusLines {
    /// Lines in the banner.
    pub fn len(&self) -> usize {
        self.n
    }

    /// True when every net runs, every feed is live and the picture is fresh.
    pub fn is_empty(&self) -> bool {
        self.n == 0
    }

    /// Line `index`: its text and what it is.
    pub fn line(&self, index: usize) -> Option<(&str, BannerKind)> {
        if index >= self.n {
            return None;
        }
        Some((text_str(self.lines.get(index)?), *self.kinds.get(index)?))
    }
}

/// The lines the safety banner starts from, with the same code the drawn banner is built from.
/// `unplaced` is the inhibition areas the picture could not place and `clipped` the texts it cut,
/// both facts of the drawn picture, and 0 where none is drawn. `reserved_header` is the layout
/// that keeps a lost feed ahead of the notices of nets that were never configured.
pub fn status_lines(
    inp: &BannerInputs<'_>,
    reserved_header: bool,
    unplaced: u32,
    clipped: u32,
) -> StatusLines {
    let mut stats = SafetyStats {
        inhibitions_unplaced: unplaced,
        text_clipped: clipped,
        ..SafetyStats::default()
    };
    let mut b = Banner::new();
    let mut tb = text_new();
    let not_provided = collect_banner(&mut b, &mut tb, inp, &mut stats, reserved_header);
    StatusLines {
        lines: b.lines,
        kinds: b.kinds,
        n: b.n,
        not_provided,
        stats,
    }
}

/// The text of the `NOT PROVIDED` status for the functions in `missing` (empty when none).
pub fn not_provided_text(missing: u8) -> TextBuf {
    let mut tb = text_new();
    if missing != 0 {
        not_provided_line(&mut tb, missing);
    }
    tb
}

/// Collects the banner's lines in priority order: the picture, the record, the nets, the probe,
/// the feeds and the areas not drawn. Returns the functions not provided. `st` carries in the
/// areas not placed and the texts cut, and out what the lines found.
fn collect_banner(
    b: &mut Banner,
    tb: &mut TextBuf,
    s: &BannerInputs<'_>,
    st: &mut SafetyStats,
    reserved_header: bool,
) -> u8 {
    match picture_state(s.newest_track_ns, s.now_ns, s.frozen_limit_ns) {
        PictureState::TimeInconsistent => {
            picture_time_inconsistent_line(tb);
            banner_add(b, tb, BannerKind::TimeInconsistent, st);
            st.time_inconsistent = true;
        }
        PictureState::Frozen { age_ns } => {
            frozen_line(tb, age_ns);
            banner_add(b, tb, BannerKind::Frozen, st);
            st.frozen = true;
        }
        PictureState::Fresh => {}
    }
    let picture_lines = b.n;
    let not_provided = collect_nets(b, tb, s, st);
    if probe_degraded_line(tb, &s.probe) {
        banner_add(b, tb, BannerKind::ProbeDegraded, st);
        st.probe_lines += 1;
    }
    if probe_sua_line(tb, &s.probe) {
        banner_add(b, tb, BannerKind::ProbeSua, st);
        st.probe_lines += 1;
    }
    let mut promoted_lost_feed = false;
    for (index, f) in s.feeds.iter().enumerate() {
        if f.state != FeedState::Live {
            feed_line(tb, f);
            let kind = BannerKind::Feed(u8::try_from(index).unwrap_or(u8::MAX));
            if reserved_header && !promoted_lost_feed && matches!(f.state, FeedState::Lost { .. }) {
                // A collapsed preview keeps an actual feed loss ahead of unconfigured-net notices.
                banner_insert(b, picture_lines, tb, kind, st);
                promoted_lost_feed = true;
            } else {
                banner_add(b, tb, kind, st);
            }
            st.feeds_shown += 1;
        }
    }
    if st.inhibitions_unplaced > 0 {
        inhibition_areas_line(tb, st.inhibitions_unplaced);
        banner_add(b, tb, BannerKind::InhibitionAreas, st);
    }
    // The record line comes last in the build (it counts the clips of every other line) and goes
    // second in the banner.
    if record_line(tb, s, st.text_clipped) {
        banner_insert(b, picture_lines, tb, BannerKind::Record, st);
        st.record_incomplete = true;
    }
    not_provided
}

fn build_inner(
    l: &mut DisplayList,
    proj: &Projection,
    s: &SafetyScene<'_>,
    stats: &mut SafetyStats,
    view: View<'_>,
) -> Result<(), DisplayError> {
    let reserved_header = view.reserved_header;
    if reserved_header && proj.top_inset < regional_status_plan_with(view.sizes)?.top_inset_px() {
        return Err(DisplayError::BadView(
            "reserved status header band is too short",
        ));
    }
    if s.frozen_limit_ns <= 0 {
        return Err(DisplayError::BadView("frozen limit must be positive"));
    }
    if s.feeds.len() > MAX_FEEDS {
        return Err(DisplayError::BadView("more feeds than the display lists"));
    }
    let charge = safety_work_charge(s);
    if charge > MAX_SAFETY_WORK as u128 {
        return Err(DisplayError::TooLarge {
            what: "safety work",
            requested: charge,
            limit: MAX_SAFETY_WORK as u128,
        });
    }
    let mut tb = text_new();

    // Inhibition areas in force.
    for i in inhibits_slice(s.inhibits) {
        if !in_force(i.start_ns, i.end_ns, s.now_ns) {
            continue;
        }
        let n = usize::from(i.area.n);
        let mut pts = [(0i32, 0i32); MAX_VERTICES];
        let mut placed = n > 0;
        for (k, slot) in pts.iter_mut().enumerate().take(n) {
            let p = i
                .area
                .lat_e7
                .get(k)
                .zip(i.area.lon_e7.get(k))
                .and_then(|(&la, &lo)| project(proj, la, lo));
            match p {
                Some(p) => *slot = p,
                None => placed = false,
            }
        }
        if !placed {
            stats.inhibitions_unplaced += 1;
            continue;
        }
        begin_polyline_w(l, palette::ALERT, LAYER_INHIBIT, 1)?;
        for &(x, y) in pts.iter().take(n) {
            push_vertex(l, x, y)?;
        }
        if let Some(&(x, y)) = pts.first() {
            push_vertex(l, x, y)?;
        }
        // The label at the highest vertex (smallest y, then smallest x).
        let top = pts
            .iter()
            .take(n)
            .min_by_key(|&&(x, y)| (y, x))
            .copied()
            .unwrap_or((0, 0));
        inhibit_label(&mut tb, i);
        if text_clipped(&tb) {
            stats.text_clipped += 1;
        }
        push_text(
            l,
            (top.0.saturating_add(px(4)), top.1.saturating_add(px(4))),
            view.sizes.safety_label,
            ALIGN_LEFT,
            palette::ALERT,
            LAYER_INHIBITION_CAPTION,
            text_str(&tb),
        )?;
        stats.inhibitions_drawn += 1;
    }

    // The banner lines, in priority order: the picture, the record, nets, feeds, unplaced areas.
    let mut b = Banner::new();
    let not_provided = collect_banner(&mut b, &mut tb, &s.inputs(), stats, reserved_header);
    draw_not_provided(l, proj, &mut tb, not_provided, stats, view)?;
    banner_draw(l, proj, &mut b, &mut tb, s.targets, stats, view)
}

/// Appends the safety indications to `l`: the inhibition areas in force, then the banner when
/// anything is not well. Draws nothing when all is well. Allocates nothing.
///
/// **An `Err` is an alarm, not a missing frame.** If the build fails before it has drawn anything
/// into the list (a bad configuration, too much work), the net lines that can be drawn are drawn
/// with a `SAFETY DISPLAY ERROR <code>` line, and the error is still returned. If the list itself
/// is faulted nothing can be drawn and the caller's frame is not shown. In both cases the shell
/// must treat `Err` as an alarm and say so by another route (aural alert, the supervisor).
pub fn build_safety(
    l: &mut DisplayList,
    proj: &Projection,
    s: &SafetyScene<'_>,
) -> Result<SafetyStats, DisplayError> {
    build_safety_with(l, proj, s, &TEXT_SIZES_TODAY)
}

/// [`build_safety`] with the banner, labels and notes drawn at `sizes`.
pub fn build_safety_with(
    l: &mut DisplayList,
    proj: &Projection,
    s: &SafetyScene<'_>,
    sizes: &TextSizes,
) -> Result<SafetyStats, DisplayError> {
    let view = View {
        reserved_header: false,
        sizes,
    };
    build_safety_with_header_placement(l, proj, s, view)
}

/// What a line of a published picture's banner is, for the counts the build keeps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PictureLineKind {
    Frozen,
    TimeInconsistent,
    Record,
    Net,
    NetAlso,
    ProbeDegraded,
    ProbeSua,
    Feed,
    /// DISPLAY NOT PRESENTING or REQUIRED NOT PRESENTED.
    NotPresenting,
}

/// One standing-status line of the banner as the engine published it.
// A7.2: cold struct, size guard waived (at most the banner's lines per frame).
#[derive(Clone, Copy, Debug)]
pub struct PictureLine<'a> {
    pub text: &'a str,
    pub kind: PictureLineKind,
}

/// One inhibition area in force as the engine published it: its vertices (latitude and longitude,
/// 1e-7 degree) and the label to write at it.
// A7.2: cold struct, size guard waived (at most the inhibition cap per frame).
#[derive(Clone, Copy, Debug)]
pub struct PictureInhibit<'a> {
    pub vertices: &'a [(i32, i32)],
    pub label: &'a str,
}

/// Everything the safety indications read when a display draws a published picture: the engine's
/// banner lines in its ranking, the `NOT PROVIDED` line, the inhibition areas in force and the
/// targets drawn. No state table and no inhibition table: the engine has decided what stands.
// A7.2: cold struct, size guard waived (one per frame).
#[derive(Clone, Copy, Debug)]
pub struct PictureSafety<'a> {
    pub lines: &'a [PictureLine<'a>],
    /// The text of the `NOT PROVIDED` status and how many functions it names; none when none.
    pub not_provided: Option<(&'a str, u32)>,
    pub inhibits: &'a [PictureInhibit<'a>],
    /// The targets drawn: those under the opaque banner are counted on it. Required.
    pub targets: &'a TargetSet,
}

fn picture_banner(b: &mut Banner, tb: &mut TextBuf, s: &PictureSafety<'_>, st: &mut SafetyStats) {
    for line in s.lines {
        text_clear(tb);
        text_push_str(tb, line.text);
        banner_add(b, tb, BannerKind::Layout, st);
        match line.kind {
            PictureLineKind::Frozen => st.frozen = true,
            PictureLineKind::TimeInconsistent => st.time_inconsistent = true,
            PictureLineKind::Record => st.record_incomplete = true,
            PictureLineKind::Net => st.nets_shown += 1,
            PictureLineKind::NetAlso => {}
            PictureLineKind::ProbeDegraded | PictureLineKind::ProbeSua => st.probe_lines += 1,
            PictureLineKind::Feed => st.feeds_shown += 1,
            PictureLineKind::NotPresenting => {}
        }
    }
}

fn picture_inner(
    l: &mut DisplayList,
    proj: &Projection,
    s: &PictureSafety<'_>,
    stats: &mut SafetyStats,
    view: View<'_>,
) -> Result<(), DisplayError> {
    if proj.top_inset < regional_status_plan_with(view.sizes)?.top_inset_px() {
        return Err(DisplayError::BadView(
            "reserved status header band is too short",
        ));
    }
    let mut tb = text_new();
    for area in s.inhibits {
        let n = area.vertices.len().min(MAX_VERTICES);
        let mut pts = [(0i32, 0i32); MAX_VERTICES];
        let mut placed = n > 0;
        for (slot, &(la, lo)) in pts.iter_mut().zip(area.vertices).take(n) {
            match project(proj, la, lo) {
                Some(p) => *slot = p,
                None => placed = false,
            }
        }
        if !placed {
            stats.inhibitions_unplaced += 1;
            continue;
        }
        begin_polyline_w(l, palette::ALERT, LAYER_INHIBIT, 1)?;
        for &(x, y) in pts.iter().take(n) {
            push_vertex(l, x, y)?;
        }
        if let Some(&(x, y)) = pts.first() {
            push_vertex(l, x, y)?;
        }
        // The label at the highest vertex (smallest y, then smallest x).
        let top = pts
            .iter()
            .take(n)
            .min_by_key(|&&(x, y)| (y, x))
            .copied()
            .unwrap_or((0, 0));
        text_clear(&mut tb);
        text_push_str(&mut tb, area.label);
        if text_clipped(&tb) {
            stats.text_clipped += 1;
        }
        push_text(
            l,
            (top.0.saturating_add(px(4)), top.1.saturating_add(px(4))),
            view.sizes.safety_label,
            ALIGN_LEFT,
            palette::ALERT,
            LAYER_INHIBITION_CAPTION,
            text_str(&tb),
        )?;
        stats.inhibitions_drawn += 1;
    }
    let mut b = Banner::new();
    picture_banner(&mut b, &mut tb, s, stats);
    if stats.inhibitions_unplaced > 0 {
        inhibition_areas_line(&mut tb, stats.inhibitions_unplaced);
        banner_add(&mut b, &tb, BannerKind::InhibitionAreas, stats);
    }
    if let Some((text, count)) = s.not_provided {
        text_clear(&mut tb);
        text_push_str(&mut tb, text);
        stats.not_provided = count;
        let (at, size) = if view.reserved_header {
            (
                (strip_not_provided_x(view.sizes)?, strip_note_y(view.sizes)?),
                view.sizes.strip_note,
            )
        } else {
            (
                (px(NOTE_X), note_y(proj, NOT_PROVIDED_ROW, view.sizes.note)?),
                view.sizes.note,
            )
        };
        push_text(
            l,
            at,
            size,
            ALIGN_LEFT,
            palette::TEXT,
            LAYER_STATUS_NOTE,
            text_str(&tb),
        )?;
    }
    banner_draw(l, proj, &mut b, &mut tb, s.targets, stats, view)
}

/// Appends the safety indications of a published picture to `l`, in the strip's reserved header:
/// the inhibition areas in force and the banner, drawn as [`build_safety_in_reserved_header_with`]
/// draws them from the engine's own tables. The areas the picture could not place are said on the
/// banner and the lines the banner has no room for are counted on it, as there; those are facts of
/// this display. An `Err` is an alarm, as there.
pub fn build_picture_safety_in_reserved_header_with(
    l: &mut DisplayList,
    proj: &Projection,
    s: &PictureSafety<'_>,
    sizes: &TextSizes,
) -> Result<SafetyStats, DisplayError> {
    if proj.top_inset < regional_status_plan_with(sizes)?.top_inset_px() {
        return Err(DisplayError::BadView(
            "reserved status header band is too short",
        ));
    }
    let view = View {
        reserved_header: true,
        sizes,
    };
    let mut stats = SafetyStats::default();
    match picture_inner(l, proj, s, &mut stats, view) {
        Ok(()) => Ok(stats),
        Err(e) => {
            if !l.faulted {
                let mut st = SafetyStats::default();
                let mut tb = text_new();
                let mut b = Banner::new();
                picture_banner(&mut b, &mut tb, s, &mut st);
                safety_display_error_line(&mut tb, &e);
                banner_insert(&mut b, 0, &tb, BannerKind::Layout, &mut st);
                // Best effort: a failure here leaves the list faulted, which the caller sees.
                let _ = banner_draw(l, proj, &mut b, &mut tb, s.targets, &mut st, view);
            }
            Err(e)
        }
    }
}

/// The layer and text size of the conflict-alert status line.
pub const CA_STATUS_SIZE: u8 = 12;

/// Draws the conflict-alert status line, `CA ACTIVE, <n> ALERTS` (`1 ALERT`) and the alert colour when the
/// net is running and `n` is not zero, or the net's own state (`CA DEGRADED`, `CA INHIBITED`,
/// `CA UNAVAILABLE`) in the alert colour. `at` is the anchor, 1/16 pixel, and `align` one of the
/// `ALIGN_*` values. The demonstration engine and the replay draw the same line through this
/// function. Appends to the list; draws one text.
pub fn build_ca_status(
    l: &mut DisplayList,
    states: &StateTable,
    inhibits: &InhibitTable,
    now_ns: i64,
    alerts: u64,
    at: (i32, i32),
    align: u8,
) -> Result<(), DisplayError> {
    let place = CaStatusPlace { at, align };
    build_ca_status_with(
        l,
        states,
        inhibits,
        now_ns,
        alerts,
        place,
        &TEXT_SIZES_TODAY,
    )
}

/// Where the conflict-alert status line is anchored. A7.2: cold, one per call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaStatusPlace {
    /// The anchor, 1/16 pixel.
    pub at: (i32, i32),
    /// One of the `ALIGN_*` values.
    pub align: u8,
}

/// [`build_ca_status`] with the line drawn at `sizes.ca_status`.
pub fn build_ca_status_with(
    l: &mut DisplayList,
    states: &StateTable,
    inhibits: &InhibitTable,
    now_ns: i64,
    alerts: u64,
    place: CaStatusPlace,
    sizes: &TextSizes,
) -> Result<(), DisplayError> {
    let status = oa_net_state::net::net_status(states, inhibits, NetId::ConflictAlert, now_ns);
    let mut line = text_new();
    let (label, colour) = match status.state {
        NetState::Running => (
            "CA ACTIVE, ",
            if alerts == 0 {
                palette::TEXT
            } else {
                palette::ALERT
            },
        ),
        NetState::Degraded { .. } => ("CA DEGRADED - REPORT TO TECHNICIAN, ", palette::ALERT),
        NetState::Inhibited => ("CA INHIBITED, ", palette::ALERT),
        NetState::Unavailable { .. } => ("CA UNAVAILABLE - REPORT TO TECHNICIAN, ", palette::ALERT),
    };
    text_push_str(&mut line, label);
    text_push_dec(&mut line, alerts, 1);
    text_push_str(&mut line, if alerts == 1 { " ALERT" } else { " ALERTS" });
    push_text(
        l,
        place.at,
        sizes.ca_status,
        place.align,
        colour,
        LAYER_BANNER,
        text_str(&line),
    )
}

/// Draws `CA STARTING` in the normal text colour: the net is running but its first scan has not yet
/// completed, so it has not reported. A caller uses it only until that first scan; a net that has
/// had a scan and still has no report is a fault and is drawn by [`build_ca_status_with`]. `at` and
/// `align` are as for [`build_ca_status`]. Appends to the list; draws one text.
pub fn build_ca_starting(
    l: &mut DisplayList,
    at: (i32, i32),
    align: u8,
) -> Result<(), DisplayError> {
    build_ca_starting_with(l, at, align, &TEXT_SIZES_TODAY)
}

/// [`build_ca_starting`] with the line drawn at `sizes.ca_status`.
pub fn build_ca_starting_with(
    l: &mut DisplayList,
    at: (i32, i32),
    align: u8,
    sizes: &TextSizes,
) -> Result<(), DisplayError> {
    let mut line = text_new();
    text_push_str(&mut line, "CA STARTING");
    push_text(
        l,
        at,
        sizes.ca_status,
        align,
        palette::TEXT,
        LAYER_BANNER,
        text_str(&line),
    )
}

/// Appends safety indications in a caller-reserved band above the traffic area.
///
/// The caller must reserve the complete renderer-planned header band. If it does not, this
/// function refuses without modifying the display list. Ordinary callers should use
/// [`build_safety`], which keeps the historical placement below the map inset.
pub fn build_safety_in_reserved_header(
    l: &mut DisplayList,
    proj: &Projection,
    s: &SafetyScene<'_>,
) -> Result<SafetyStats, DisplayError> {
    build_safety_in_reserved_header_with(l, proj, s, &TEXT_SIZES_TODAY)
}

/// [`build_safety_in_reserved_header`] with the strip drawn at `sizes`.
pub fn build_safety_in_reserved_header_with(
    l: &mut DisplayList,
    proj: &Projection,
    s: &SafetyScene<'_>,
    sizes: &TextSizes,
) -> Result<SafetyStats, DisplayError> {
    if proj.top_inset < regional_status_plan_with(sizes)?.top_inset_px() {
        return Err(DisplayError::BadView(
            "reserved status header band is too short",
        ));
    }
    let view = View {
        reserved_header: true,
        sizes,
    };
    build_safety_with_header_placement(l, proj, s, view)
}

fn build_safety_with_header_placement(
    l: &mut DisplayList,
    proj: &Projection,
    s: &SafetyScene<'_>,
    view: View<'_>,
) -> Result<SafetyStats, DisplayError> {
    let mut stats = SafetyStats::default();
    match build_inner(l, proj, s, &mut stats, view) {
        Ok(()) => Ok(stats),
        Err(e) => {
            if !l.faulted {
                let mut st = SafetyStats::default();
                let mut tb = text_new();
                let mut b = Banner::new();
                let not_provided = collect_nets(&mut b, &mut tb, &s.inputs(), &mut st);
                // Best effort, like the banner: the functions not provided stay named.
                let _ = draw_not_provided(l, proj, &mut tb, not_provided, &mut st, view);
                safety_display_error_line(&mut tb, &e);
                banner_insert(&mut b, 0, &tb, BannerKind::Layout, &mut st);
                // Best effort: a failure here leaves the list faulted, which the caller sees.
                let _ = banner_draw(l, proj, &mut b, &mut tb, s.targets, &mut st, view);
            }
            Err(e)
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::indexing_slicing,
    clippy::panic
)]
mod banner_tests {
    use super::*;
    use crate::core::project::{projection_new, unproject};
    use crate::core::raster::{frame_len, rasterize, FrameSpec};
    use crate::core::status_strip::regional_status_plan;
    use crate::core::traffic::{
        build_traffic, caps_add, targets_new, targets_push, traffic_caps, Target, TrafficStyle,
        DEFAULT_STYLE, IDENT_UNKNOWN, NO_IDENT, NO_REACQ, NO_U16,
    };
    use oa_net_state::inhibit::inhibits_new;
    use oa_net_state::net::state_table_new;

    fn assert_border_stays_before_overflow(
        plan: &super::super::status_strip::RegionalStatusPlan,
        list: &DisplayList,
        pixels: &[u8],
        spec: &FrameSpec,
    ) {
        let overflow_top = plan
            .row(StatusStripRow::MsawOverflow)
            .expect("MSAW overflow row exists")
            .reserved_bounds()
            .y0
            * 16;
        let backdrop_count = list
            .rects
            .layer
            .iter()
            .filter(|&&layer| layer == LAYER_BANNER_BG)
            .count();
        assert_eq!(backdrop_count, 1, "one compact safety backdrop is drawn");
        let backdrop_index = list
            .rects
            .layer
            .iter()
            .position(|&layer| layer == LAYER_BANNER_BG)
            .expect("safety backdrop layer exists");
        let rect_x0 = *list
            .rects
            .x0
            .get(backdrop_index)
            .expect("backdrop x0 exists");
        let rect_x1 = *list
            .rects
            .x1
            .get(backdrop_index)
            .expect("backdrop x1 exists");
        let rect_y1 = *list
            .rects
            .y1
            .get(backdrop_index)
            .expect("backdrop y1 exists");
        assert!(
            rect_y1 < overflow_top,
            "inclusive backdrop edge stays in its band"
        );
        let alert =
            crate::core::palette::bytes_of(palette::ALERT).expect("alert palette entry exists");
        let edge_x = usize::try_from((rect_x0 + rect_x1) / 32).expect("edge x is nonnegative");
        let edge_y = usize::try_from(rect_y1 / 16).expect("edge y is nonnegative");
        let stride = usize::try_from(spec.stride).expect("stride fits");
        let edge_offset = edge_y * stride + edge_x * 4;
        assert_eq!(
            pixels.get(edge_offset..edge_offset + 4),
            Some(alert.as_slice())
        );
        let overflow_y = usize::try_from(overflow_top / 16).expect("overflow y is nonnegative");
        let overflow_offset = overflow_y * stride + edge_x * 4;
        assert_ne!(
            pixels.get(overflow_offset..overflow_offset + 4),
            Some(alert.as_slice())
        );
    }

    fn assert_traffic_symbols_visible(pixels: &[u8], spec: &FrameSpec, target_y: i32) {
        let target =
            crate::core::palette::bytes_of(palette::TARGET).expect("target palette entry exists");
        for x_px in [20, 40, 60, 80, 100] {
            let mut found = false;
            for y in usize::try_from(target_y - 2).expect("target y is nonnegative")
                ..=usize::try_from(target_y + 2).expect("target y fits the raster")
            {
                for x in
                    usize::try_from(x_px - 2).unwrap_or(0)..=usize::try_from(x_px + 2).unwrap_or(0)
                {
                    let offset = y * usize::try_from(spec.stride).expect("stride fits") + x * 4;
                    if pixels.get(offset..offset + 4) == Some(target.as_slice()) {
                        found = true;
                    }
                }
            }
            assert!(found, "traffic symbol at x={x_px} remains visible");
        }
    }

    // Mutation killed: legacy safety text is scaled into off-canvas coordinates twice.
    // REQ: OA-REG-020
    #[test]
    fn legacy_safety_banner_uses_whole_pixel_baseline_and_rasterizes_text() {
        let projection = projection_new(410_000_000, -870_000_000, 100.0, 800, 600, 0)
            .expect("legacy projection is valid");
        let mut list = crate::core::list::list_new(safety_caps())
            .expect("legacy safety display list is valid");
        let states =
            state_table_new(5_000_000_000, 2_000_000_000).expect("legacy state table is valid");
        let inhibits = inhibits_new();
        let targets = targets_new(0).expect("legacy target set is empty");
        let feeds = [FeedStatus {
            name: *b"TRACK\0\0\0",
            state: FeedState::Disconnected,
        }];
        let stats = build_safety(
            &mut list,
            &projection,
            &SafetyScene {
                states: &states,
                inhibits: &inhibits,
                now_ns: 100_000_000_000,
                feeds: &feeds,
                newest_track_ns: None,
                frozen_limit_ns: 5_000_000_000,
                targets: &targets,
                probe: ProbeBanner::default(),
            },
        )
        .expect("legacy safety banner is admitted");
        assert!(stats.banner_lines > 0, "disconnected feed creates a banner");
        let banner_line = list
            .texts
            .layer
            .iter()
            .position(|&layer| layer == LAYER_BANNER)
            .expect("legacy banner includes text");
        assert_eq!(
            list.texts.y.get(banner_line),
            Some(&(112 * 16)),
            "independent first baseline is the legend row plus 8 px"
        );

        let spec = FrameSpec {
            width: 800,
            height: 600,
            stride: 3_200,
        };
        let mut pixels = vec![0; frame_len(&spec)];
        rasterize(&list, &spec, &mut pixels).expect("legacy frame rasterizes");
        let alert =
            crate::core::palette::bytes_of(palette::ALERT).expect("alert palette entry exists");
        let stride = usize::try_from(spec.stride).expect("stride fits");
        let visible_text_ink = (112_usize..128).any(|y| {
            (12_usize..200).any(|x| {
                let offset = y * stride + x * 4;
                pixels.get(offset..offset + 4) == Some(alert.as_slice())
            })
        });
        assert!(
            visible_text_ink,
            "legacy banner glyph pixels remain visible"
        );
    }

    // Counting the targets under two boxes in one pass gives what two passes give: each box has
    // targets on every side of each of its four edges, and a target off the map is under neither.
    // REQ: OA-REG-020
    #[test]
    fn targets_under_two_boxes_are_the_counts_of_each_box_alone() {
        let proj = projection_new(410_000_000, -870_000_000, 100.0, 800, 600, 40)
            .expect("synthetic projection is valid");
        let mut targets = targets_new(600).expect("target capacity is valid");
        let mut at = |x_px: i32, y_px: i32, addr: u32| {
            let (lat_e7, lon_e7) =
                unproject(&proj, x_px * 16, y_px * 16).expect("synthetic target projects");
            targets_push(
                &mut targets,
                &Target {
                    lat_e7,
                    lon_e7,
                    alt_ft: 20_000,
                    addr,
                    ident_age_s: u32::MAX,
                    r95_m: 0.0,
                    trail: [(0, 0); crate::core::traffic::MAX_TRAIL],
                    callsign: [0; 8],
                    track_ddeg: NO_U16,
                    gs_dkt: NO_U16,
                    reacq_age_s: NO_REACQ,
                    meas_age_s: 0,
                    ident: NO_IDENT,
                    flags: 0,
                    vrate_fpm: 0,
                    trail_len: 0,
                    ident_state: IDENT_UNKNOWN,
                },
            )
            .expect("synthetic target is valid");
        };
        // A grid of targets across the map, so any box holds several.
        let mut addr = 0x00ab_0000;
        for y in (50..=590).step_by(20) {
            for x in (10..=790).step_by(40) {
                at(x, y, addr);
                addr += 1;
            }
        }
        let boxes = [
            (100 * 16, 100 * 16, 300 * 16, 200 * 16),
            (100 * 16, 100 * 16, 300 * 16 - 1, 200 * 16),
            (100 * 16 + 1, 100 * 16, 300 * 16, 200 * 16 - 1),
            (0, 0, 800 * 16, 600 * 16),
            (50 * 16, 70 * 16, 50 * 16, 70 * 16),
            (-5, -5, -1, -1),
        ];
        for first in boxes {
            for second in boxes {
                let (a, b) = targets_under_two(&targets, &proj, first, second);
                assert_eq!(a, targets_under(&targets, &proj, first), "{first:?}");
                assert_eq!(b, targets_under(&targets, &proj, second), "{second:?}");
            }
        }
        // The counts are real: the whole frame holds every target, the box on one target one.
        assert_eq!(
            targets_under(&targets, &proj, (0, 0, 800 * 16, 600 * 16)),
            u32::try_from(targets_columns(&targets).addr.len()).unwrap_or(0)
        );
        assert_eq!(
            targets_under(&targets, &proj, (50 * 16, 70 * 16, 50 * 16, 70 * 16)),
            1
        );
        assert_eq!(targets_under(&targets, &proj, (-5, -5, -1, -1)), 0);
    }

    // Mutation: retaining the legacy compact y baselines must fail these actual presenter rows.
    // REQ: OA-REG-020
    #[test]
    fn compact_status_banner_keeps_traffic_visible_and_faults_counted() {
        let plan = regional_status_plan().expect("regional status geometry is valid");
        let inset = plan.top_inset_px();
        let target_y = i32::try_from(inset).expect("strip inset fits the fixture") + 22;
        let proj = projection_new(410_000_000, -870_000_000, 100.0, 800, 600, inset)
            .expect("synthetic projection is valid");
        let style = TrafficStyle {
            vector_min: 0.0,
            trail_n: 0,
            reacquired_s: 0,
            ..DEFAULT_STYLE
        };
        let mut targets = targets_new(5).expect("target capacity is valid");
        for (index, x_px) in [20, 40, 60, 80, 100].into_iter().enumerate() {
            let (lat_e7, lon_e7) = unproject(&proj, x_px * 16, target_y * 16)
                .expect("synthetic target projects on the map");
            targets_push(
                &mut targets,
                &Target {
                    lat_e7,
                    lon_e7,
                    alt_ft: 20_000,
                    addr: 0x00ab_c000 + u32::try_from(index).unwrap_or(0),
                    ident_age_s: u32::MAX,
                    r95_m: 0.0,
                    trail: [(0, 0); crate::core::traffic::MAX_TRAIL],
                    callsign: [0; 8],
                    track_ddeg: NO_U16,
                    gs_dkt: NO_U16,
                    reacq_age_s: NO_REACQ,
                    meas_age_s: 0,
                    ident: NO_IDENT,
                    flags: 0,
                    vrate_fpm: 0,
                    trail_len: 0,
                    ident_state: IDENT_UNKNOWN,
                },
            )
            .expect("synthetic target is valid");
        }

        let mut list = crate::core::list::list_new(
            caps_add(
                &traffic_caps(5, &style).expect("traffic capacities"),
                &safety_caps(),
            )
            .expect("combined capacities fit"),
        )
        .expect("synthetic list is valid");
        build_traffic(&mut list, &proj, &oa_geo::wgs84(), &targets, &style)
            .expect("synthetic traffic renders");

        let states =
            state_table_new(5_000_000_000, 2_000_000_000).expect("synthetic state table is valid");
        let inhibits = inhibits_new();
        let feeds = [
            FeedStatus {
                name: *b"TRACK\0\0\0",
                state: FeedState::Disconnected,
            },
            FeedStatus {
                name: *b"FLIGHT\0\0",
                state: FeedState::Lost { age_ms: 12_000 },
            },
            FeedStatus {
                name: *b"ROUTE\0\0\0",
                state: FeedState::NoMessageSeen,
            },
            FeedStatus {
                name: *b"WEATHER\0",
                state: FeedState::Slow { age_ms: 5_000 },
            },
            FeedStatus {
                name: *b"ADAPT\0\0\0",
                state: FeedState::RejectedInput { count: 3 },
            },
        ];
        let stats = build_safety_in_reserved_header(
            &mut list,
            &proj,
            &SafetyScene {
                states: &states,
                inhibits: &inhibits,
                now_ns: 100_000_000_000,
                feeds: &feeds,
                newest_track_ns: Some(100_000_000_000),
                frozen_limit_ns: 5_000_000_000,
                targets: &targets,
                probe: ProbeBanner::default(),
            },
        )
        .expect("status faults render");

        // A fresh state table: no net has reported. Area proximity and approach path are not
        // provided and take no row, so two nets are shown and two are named on the status line.
        assert_eq!(stats.nets_shown, 2);
        assert_eq!(stats.not_provided, 2);
        assert_eq!(stats.feeds_shown as usize, feeds.len());
        assert!(
            stats.banner_hidden > 0,
            "overflow remains explicitly reported"
        );
        assert_eq!(stats.targets_under_banner, 0);
        let safety_first = plan
            .row(StatusStripRow::Safety(0))
            .expect("first compact safety row exists");
        let safety_second = plan
            .row(StatusStripRow::Safety(1))
            .expect("second compact safety row exists");
        let banner_rows = list
            .texts
            .layer
            .iter()
            .zip(&list.texts.y)
            .filter_map(|(&layer, &y)| (layer == LAYER_BANNER).then_some(y))
            .collect::<Vec<_>>();
        assert_eq!(
            banner_rows,
            [safety_first.y_px() * 16, safety_second.y_px() * 16]
        );

        let spec = FrameSpec {
            width: 800,
            height: 600,
            stride: 3_200,
        };
        let mut pixels = vec![0; frame_len(&spec)];
        rasterize(&list, &spec, &mut pixels).expect("consumer rasterizes complete list");
        assert_border_stays_before_overflow(&plan, &list, &pixels, &spec);
        assert_traffic_symbols_visible(&pixels, &spec, target_y);
    }

    #[test]
    fn reserved_header_opt_in_refuses_without_a_sufficient_reserved_band() {
        let proj = projection_new(410_000_000, -870_000_000, 100.0, 800, 600, 120)
            .expect("projection leaves a usable map area");
        let mut list =
            crate::core::list::list_new(safety_caps()).expect("synthetic safety list is valid");
        let states =
            state_table_new(5_000_000_000, 2_000_000_000).expect("synthetic state table is valid");
        let inhibits = inhibits_new();
        let targets = targets_new(0).expect("empty target capacity is valid");
        let feeds = [];

        assert!(build_safety_in_reserved_header(
            &mut list,
            &proj,
            &SafetyScene {
                states: &states,
                inhibits: &inhibits,
                now_ns: 100_000_000_000,
                feeds: &feeds,
                newest_track_ns: None,
                frozen_limit_ns: 5_000_000_000,
                targets: &targets,
                probe: ProbeBanner::default(),
            },
        )
        .is_err());
        assert!(list.lines.x0.is_empty());
        assert!(list.rects.x0.is_empty());
        assert!(list.texts.x.is_empty());
        assert!(!list.faulted);
    }

    // The reserved header is as wide as the widest line the banner can show, the 119-character
    // degraded net line at x=8, size=10 with the renderer's padding, and no narrower: it is the
    // maximum itself, and no probe line passes it. The line is `CONFLICT ALERT` (14), ` DEGRADED: `
    // (11), `SUPPRESSION LOG FULL - REPORT TO TECHNICIAN` (43), `, AREA 999999+` (14), `, COUNT
    // 999999+` (15), `, AGE 999999+S` (14) and `, INH 64` (8), so its padded right edge is
    // 6 + 119 * 10 + 4 = 1200.
    // REQ: OA-REG-073
    #[test]
    fn the_reserved_header_is_as_wide_as_the_widest_banner_line() {
        let plan = crate::core::status_strip::regional_status_plan().unwrap();
        let width = reserved_header_maximum_width(&plan).unwrap();
        assert_eq!(width, 6 + 119 * 10 + 4);
        assert_eq!(width, 1200);
        // The widest real line, built from the formatter, is 119 characters and its right edge is
        // the width itself on both safety rows; its 120-character neighbour would pass it.
        let longest = NetStatus {
            net: NetId::ConflictAlert,
            state: NetState::Degraded {
                reason: Reason::SuppressionLogFull,
                area: Area::Polygon(u32::MAX),
                count: u32::MAX,
            },
            inhibitions: u32::try_from(INHIBIT_CAP).unwrap(),
            age_ns: Some(i64::MAX),
            also: AlsoReasons::NONE,
        };
        let mut line = text_new();
        net_line(&mut line, &longest);
        assert_eq!(
            text_str(&line),
            "CONFLICT ALERT DEGRADED: SUPPRESSION LOG FULL - REPORT TO TECHNICIAN, AREA 999999+, COUNT 999999+, AGE 999999+S, INH 64"
        );
        assert_eq!(text_str(&line).chars().count(), 119);
        for slot in 0..2 {
            let row = plan.row(StatusStripRow::Safety(slot)).unwrap();
            assert_eq!(reserved_text_right(row, &line).unwrap(), width);
            assert_eq!(row.bounds_for(text_str(&line)).unwrap().x1, 1200);
            let longer = format!("{}X", text_str(&line));
            assert_eq!(row.bounds_for(&longer).unwrap().x1, 1200 + 10);
        }
        let widest = ProbeBanner {
            pairs_not_evaluated: u32::MAX,
            sua_not_loaded: u32::MAX,
            sua_inactive: u32::MAX,
        };
        let row = plan.row(StatusStripRow::Safety(0)).unwrap();
        let mut text = text_new();
        for line in [probe_degraded_line, probe_sua_line] {
            assert!(line(&mut text, &widest));
            assert!(reserved_text_right(row, &text).unwrap() < width);
        }
        // The area line at its widest, both counts capped, is this text and fits its row.
        assert!(probe_sua_line(&mut text, &widest));
        assert_eq!(
            text_str(&text),
            "PROBE: SUA NOT LOADED - REPORT TO TECHNICIAN (999999+) INACTIVE (999999+)"
        );
        assert!(!text_clipped(&text));
        assert!(reserved_text_right(row, &text).unwrap() < width);
    }

    #[test]
    fn not_provided_line_at_its_longest_is_exact() {
        let mut tb = text_new();
        let ap = 1u8 << net_index(NetId::AreaProximity);
        let path = 1u8 << net_index(NetId::ApproachPath);
        assert_ne!(ap, path);
        not_provided_line(&mut tb, ap + path);
        assert_eq!(
            text_str(&tb),
            "NOT PROVIDED - REPORT TO TECHNICIAN: AREA PROXIMITY, APPROACH PATH"
        );
        assert_eq!(not_provided_max_chars(), 66);
        assert_eq!(not_provided_max_chars(), text_str(&tb).len());
        // Either alone is shorter, so the maximum names both.
        for one in [ap, path] {
            not_provided_line(&mut tb, one);
            assert!(text_str(&tb).len() < 66);
        }
    }
}
