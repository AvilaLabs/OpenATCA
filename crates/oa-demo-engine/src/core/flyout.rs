//! Class: core (RULESET B1, B7). Entry by pointing in the recorded demo (OA-UI-031 to OA-UI-036, OA-DEMO-032): the flyout a
//! click on a data block's altitude field or fourth line opens, its placement away from the alerts, what a choice writes on
//! the entry line, the keys of the message composition area, and the notes a reported altitude and fourth-line free text
//! leave under a block. A choice sends nothing: it writes the line a keyboard would have typed, with the aircraft named, and
//! Enter or a second click on the same choice sends it as any typed line is sent, so the log, the answer and the replay are
//! the typed entry's own. The pure parts (the lists, the entries, the limits, the placement) are `oa_display::core::flyout`.
//! A flyout is drawn from a list of its own over the scope's frame: the scope's list, and the room pinned for it, are
//! untouched, and a frame with no flyout and no note is the frame without this module.

extern crate alloc;
use super::select::DrawnAircraft;
use super::{callsign_text, text_at, text_bounds, DemoEngine, What, NO_ALT, SCOPE_TOP_PX};
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use oa_display::core::flyout;
use oa_display::core::flyout::{
    altitude_scale, Rect, Scale, FREE_TEXT_BEFORE_HANDOFF, FREE_TEXT_CLEAR, HEADINGS,
    REPORTED_MAX_HUNDREDS, REPORTED_MIN_HUNDREDS, ROWS, SPEEDS,
};
use oa_display::core::list::{
    list_clear, push_line, push_rect, push_text, DisplayError, ListCaps, ALIGN_LEFT,
};
use oa_display::core::{palette, traffic::block_pitch, traffic::cid_of};

/// The most aircraft that hold a note (fourth-line text or a reported altitude) at once.
const MAX_NOTES: usize = 128;
/// The padding inside a flyout, pixels.
const PAD_PX: i32 = 3;
/// Layers of the overlay: the fill, the lines, the text.
const FILL: u8 = 1;
const LINES: u8 = 2;
const TEXT: u8 = 3;

/// The room of the overlay list: a note's fill and text for each aircraft that can hold one, and a flyout's rows.
pub(super) const fn overlay_caps() -> ListCaps {
    let bar = oa_display::core::toolbar::toolbar_caps();
    ListCaps {
        lines: 24 + bar.lines,
        rects: MAX_NOTES + 24 + bar.rects,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts: MAX_NOTES + 24 + bar.texts,
        text_bytes: MAX_NOTES * 24 + 600 + bar.text_bytes,
    }
}

/// Which flyout is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The altitude field of the block: assigned altitudes, or reported ones for an aircraft with no Mode C.
    Altitude,
    /// The fourth line: heading, speed and free text.
    Fourth,
}

/// A section of the flyout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    Heading,
    Speed,
    Text,
    Assigned,
    Reported,
}

/// A choice a flyout holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    /// An assigned altitude, feet.
    Altitude(i32),
    /// A reported altitude, hundreds of feet.
    Reported(u32),
    /// A heading, degrees (360 for north).
    Heading(i32),
    /// A speed, knots.
    Speed(i32),
    /// Free text to be typed: the line is written `QS ` and the flyout closes.
    TextEntry,
    /// Takes the free text off the fourth line.
    TextClear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Hit {
    Choice(Choice),
    Up,
    Down,
    Tab(Section),
}

/// What a press inside an open flyout did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Press {
    /// The press was not on the flyout.
    Outside,
    /// The flyout took it: a choice written on the entry line, a scroll, a section, or nothing.
    Taken,
    /// The second press on the choice that is on the entry line: the line is to be entered.
    Send,
}

#[derive(Clone, Debug)]
struct Open {
    kind: Kind,
    address: u32,
    section: Section,
    centres: [i32; 5],
    armed: Option<Choice>,
    rect: Option<Rect>,
    hits: Vec<(Rect, Hit)>,
}

/// What the fourth line and a reported altitude hold for one aircraft.
#[derive(Clone, Copy, Debug)]
struct Note {
    address: u32,
    text: [u8; flyout::FREE_TEXT_MAX],
    text_len: usize,
    reported_hundreds: u32,
}

impl Note {
    fn text(&self) -> &str {
        core::str::from_utf8(self.text.get(..self.text_len).unwrap_or_default()).unwrap_or("")
    }

    const fn is_empty(&self) -> bool {
        self.text_len == 0 && self.reported_hundreds == 0
    }
}

/// The flyout open, if one is, and the notes under the blocks.
pub(super) struct FlyoutState {
    open: Option<Open>,
    notes: Vec<Note>,
}

impl FlyoutState {
    pub(super) fn new() -> Self {
        Self {
            open: None,
            notes: Vec::with_capacity(MAX_NOTES),
        }
    }
}

/// Where a click on an aircraft landed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Zone {
    /// The symbol.
    Symbol,
    /// The block, off its altitude field and fourth line (the identification row).
    Block,
    /// The altitude field of the block.
    Altitude,
    /// The fourth line: the rows of the block under the altitude field.
    Fourth,
}

/// What the page can read of an open flyout.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FlyoutView {
    pub kind: Kind,
    pub address: u32,
    pub rect: Option<Rect>,
    /// Each row that can be pressed: its box and its words.
    pub rows: Vec<(Rect, String)>,
}

fn contains(r: &Rect, x: i32, y: i32) -> bool {
    (r[0]..r[2]).contains(&x) && (r[1]..r[3]).contains(&y)
}

fn grown(r: &Rect, by: i32) -> Rect {
    [r[0] - by, r[1] - by, r[2] + by, r[3] + by]
}

impl DemoEngine {
    /// The words of the entry line that name an aircraft: its callsign, or when it has none the three characters of the
    /// computer ID of its block.
    pub(super) fn flid_of(&self, address: u32) -> String {
        let callsign = self
            .index_of_address(address)
            .and_then(|ix| self.histories.get(ix))
            .map(|h| callsign_text(&h.callsign))
            .unwrap_or_default();
        if callsign.is_empty() {
            String::from_utf8_lossy(&cid_of(address)).into_owned()
        } else {
            callsign
        }
    }

    /// Where the keys of the message composition area and of an open flyout are taken, before the view keys: Escape
    /// closes a flyout, or else empties the entry line; Insert toggles overstrike; Ctrl+R recalls the last line entered;
    /// Ctrl+Left and Ctrl+Right and End move the cursor; with a flyout open the up and down arrows scroll it.
    pub(super) fn apply_entry_key(&mut self, usage: u32, modifiers: u32) -> bool {
        const CTRL: u32 = 2;
        match (usage, modifiers) {
            (0x29, 0) => {
                if self.flyout.open.is_some() {
                    self.close_flyout();
                } else {
                    self.line.clear();
                }
            }
            (0x49, 0) => self.line.toggle_mode(),
            (0x15, CTRL) => {
                self.line.recall();
            }
            (0x50, CTRL) => self.line.move_cursor(false),
            (0x4f, CTRL) => self.line.move_cursor(true),
            (0x4d, 0) => self.line.cursor_to_end(),
            (0x52 | 0x51, 0) if self.flyout.open.is_some() => self.scroll_flyout(usage == 0x52),
            _ => return false,
        }
        true
    }

    /// The cursor of the entry line and whether it is in overstrike (the default) and not insert.
    pub fn entry_cursor(&self) -> (usize, bool) {
        (self.line.cursor(), self.line.overstrike())
    }

    /// The last line entered, which the recall key puts back.
    pub fn recall_text(&self) -> &str {
        self.line.last()
    }

    /// The flyout is shut. The entry line is left as it is.
    pub fn close_flyout(&mut self) {
        self.flyout.open = None;
    }

    /// Which flyout is open and on whom.
    pub fn flyout_open(&self) -> Option<(Kind, u32)> {
        self.flyout.open.as_ref().map(|o| (o.kind, o.address))
    }

    /// The open flyout as the last frame drew it.
    pub fn flyout_view(&self) -> Option<FlyoutView> {
        let open = self.flyout.open.as_ref()?;
        Some(FlyoutView {
            kind: open.kind,
            address: open.address,
            rect: open.rect,
            rows: open
                .hits
                .iter()
                .map(|(r, hit)| (*r, self.hit_words(open, *hit)))
                .collect(),
        })
    }

    fn hit_words(&self, open: &Open, hit: Hit) -> String {
        match hit {
            Hit::Up => String::from("UP"),
            Hit::Down => String::from("DOWN"),
            Hit::Tab(section) => String::from(section_name(section)),
            Hit::Choice(choice) => self.choice_words(open.address, choice),
        }
    }

    fn choice_words(&self, _address: u32, choice: Choice) -> String {
        match choice {
            Choice::Altitude(ft) => format!("{:03}", ft / 100),
            Choice::Reported(h) => format!("{h:03}"),
            Choice::Heading(d) => format!("{d:03}"),
            Choice::Speed(k) => format!("{k:03}"),
            Choice::TextEntry => String::from("ENTER TEXT"),
            Choice::TextClear => String::from(FREE_TEXT_CLEAR),
        }
    }

    /// The line a choice stands for: what a keyboard would type, with the aircraft named.
    pub fn choice_entry(&self, address: u32, choice: Choice) -> String {
        let flid = self.flid_of(address);
        match choice {
            Choice::Altitude(ft) => flyout::assigned_altitude_entry(&flid, ft),
            Choice::Reported(h) => flyout::reported_altitude_entry(&flid, h),
            Choice::Heading(d) => flyout::heading_entry(&flid, d),
            Choice::Speed(k) => flyout::speed_entry(&flid, k),
            Choice::TextEntry => String::from("QS "),
            Choice::TextClear => format!("QS {FREE_TEXT_CLEAR} {flid}"),
        }
    }

    fn scale_of(&self, open: &Open) -> Option<Scale> {
        match open.section {
            Section::Assigned | Section::Reported => {
                let (floor, ceiling) = self.sector_position.band_ft();
                Some(altitude_scale(floor, ceiling))
            }
            Section::Heading => Some(HEADINGS),
            Section::Speed => Some(SPEEDS),
            Section::Text => None,
        }
    }

    fn centre_slot(section: Section) -> usize {
        match section {
            Section::Assigned => 0,
            Section::Reported => 1,
            Section::Heading => 2,
            Section::Speed => 3,
            Section::Text => 4,
        }
    }

    fn scroll_flyout(&mut self, up: bool) {
        let Some(open) = self.flyout.open.as_ref() else {
            return;
        };
        let Some(scale) = self.scale_of(open) else {
            return;
        };
        let slot = Self::centre_slot(open.section);
        let Some(open) = self.flyout.open.as_mut() else {
            return;
        };
        let centre = open.centres.get(slot).copied().unwrap_or(0);
        let next = scale.scroll(centre, up);
        if let Some(c) = open.centres.get_mut(slot) {
            *c = next;
        }
        open.armed = None;
    }

    /// The ground speed and track of an aircraft of the frame, knots and degrees, when the tracker has them.
    fn motion_of(&self, address: u32) -> (Option<i32>, Option<i32>) {
        let cols = oa_display::core::traffic::targets_columns(&self.target_set);
        let Some(ix) = cols.addr.iter().position(|&a| a == address) else {
            return (None, None);
        };
        let known = |v: Option<&u16>| {
            v.copied()
                .filter(|&v| v != oa_display::core::traffic::NO_U16)
        };
        (
            known(cols.gs_dkt.get(ix)).map(|v| (i32::from(v) + 5) / 10),
            known(cols.track_ddeg.get(ix)).map(|v| (i32::from(v) + 5) / 10),
        )
    }

    /// The altitude of an aircraft of the frame, feet, or `NO_ALT` (-32768 ft... see the display crate) when it has no Mode C.
    pub fn altitude_of(&self, address: u32) -> i32 {
        self.target_views
            .iter()
            .position(|v| v.address == address)
            .and_then(|ix| self.target_alts.get(ix))
            .copied()
            .unwrap_or(NO_ALT)
    }

    /// Opens a flyout on an aircraft of the last frame. It is laid out at once, so that an aircraft with no room for it
    /// beside its block, clear of the alerts, takes none and the answer says so. False when none was opened.
    pub fn open_flyout(&mut self, kind: Kind, address: u32) -> bool {
        let (floor, ceiling) = self.sector_position.band_ft();
        let alt_scale = altitude_scale(floor, ceiling);
        let no_mode_c = self.altitude_of(address) == NO_ALT;
        let reported_ft = self
            .note_of(address)
            .map(|n| i32::try_from(n.reported_hundreds * 100).unwrap_or(0))
            .filter(|&ft| ft > 0);
        let alt_centre = alt_scale.snap(if no_mode_c {
            reported_ft.unwrap_or(floor)
        } else {
            self.altitude_of(address)
        });
        let (gs, track) = self.motion_of(address);
        let hdg = HEADINGS.snap(track.map_or(360, |d| if d == 0 { 360 } else { d }));
        let spd = SPEEDS.snap(gs.unwrap_or(250));
        self.flyout.open = Some(Open {
            kind,
            address,
            section: match kind {
                Kind::Altitude if no_mode_c => Section::Reported,
                Kind::Altitude => Section::Assigned,
                Kind::Fourth => Section::Heading,
            },
            centres: [alt_centre, alt_centre, hdg, spd, 0],
            armed: None,
            rect: None,
            hits: Vec::new(),
        });
        if self.layout_flyout() {
            true
        } else {
            self.flyout.open = None;
            let name = self.name_of(address);
            self.say(format!(
                "NO ROOM FOR A FLYOUT ON {name} CLEAR OF THE ALERTS AND OTHER AIRCRAFT. TYPE THE ENTRY, OR USE SMALLER TEXT"
            ));
            false
        }
    }

    /// The zone of an aircraft's block or symbol a click at a pixel lands in.
    pub fn zone_at(&self, address: u32, x: i32, y: i32) -> Zone {
        let Some(mark) = self.drawn_aircraft.iter().find(|a| a.address == address) else {
            return Zone::Symbol;
        };
        if mark.alt_row.is_some_and(|r| contains(&r, x, y)) {
            return Zone::Altitude;
        }
        if mark.fourth_zone.is_some_and(|r| contains(&r, x, y)) {
            return Zone::Fourth;
        }
        if mark.block.is_some_and(|r| contains(&r, x, y)) {
            return Zone::Block;
        }
        Zone::Symbol
    }

    /// The box of an aircraft's altitude field and of its fourth line in the last frame, when it has them.
    pub fn field_boxes(&self, address: u32) -> (Option<Rect>, Option<Rect>) {
        self.drawn_aircraft
            .iter()
            .find(|a| a.address == address)
            .map_or((None, None), |a| (a.alt_row, a.fourth_zone))
    }

    /// A press at a pixel with a flyout open. On a choice the entry line is written with the line it stands for, and the
    /// choice is armed; pressing the armed choice again, with the line still as written, is [`Press::Send`].
    pub fn flyout_press(&mut self, x: i32, y: i32) -> Press {
        let Some(open) = self.flyout.open.as_ref() else {
            return Press::Outside;
        };
        if !open.rect.is_some_and(|r| contains(&r, x, y)) {
            return Press::Outside;
        }
        let Some(hit) = open
            .hits
            .iter()
            .find(|(r, _)| contains(r, x, y))
            .map(|(_, h)| *h)
        else {
            return Press::Taken;
        };
        let address = open.address;
        match hit {
            Hit::Up | Hit::Down => self.scroll_flyout(matches!(hit, Hit::Up)),
            Hit::Tab(section) => {
                if let Some(open) = self.flyout.open.as_mut() {
                    open.section = section;
                    open.armed = None;
                }
            }
            Hit::Choice(choice) => {
                let line = self.choice_entry(address, choice);
                let armed = self.flyout.open.as_ref().and_then(|o| o.armed);
                if armed == Some(choice) && self.line.text().eq_ignore_ascii_case(&line) {
                    return Press::Send;
                }
                if self.line.set(&line).is_err() {
                    return Press::Taken;
                }
                if choice == Choice::TextEntry {
                    // The words are typed after `QS `, and the entry is about the aircraft the click selected.
                    self.close_flyout();
                } else if let Some(open) = self.flyout.open.as_mut() {
                    open.armed = Some(choice);
                }
            }
        }
        Press::Taken
    }

    // -- notes --------------------------------------------------------------------------------------------------

    fn note_of(&self, address: u32) -> Option<&Note> {
        self.flyout
            .notes
            .binary_search_by_key(&address, |n| n.address)
            .ok()
            .and_then(|at| self.flyout.notes.get(at))
    }

    fn note_mut(&mut self, address: u32) -> Option<&mut Note> {
        let at = match self
            .flyout
            .notes
            .binary_search_by_key(&address, |n| n.address)
        {
            Ok(at) => at,
            Err(at) => {
                if self.flyout.notes.len() >= MAX_NOTES {
                    return None;
                }
                self.flyout.notes.insert(
                    at,
                    Note {
                        address,
                        text: [0; flyout::FREE_TEXT_MAX],
                        text_len: 0,
                        reported_hundreds: 0,
                    },
                );
                at
            }
        };
        self.flyout.notes.get_mut(at)
    }

    /// The fourth-line free text of an aircraft, if it has some.
    pub fn free_text_of(&self, address: u32) -> Option<String> {
        self.note_of(address)
            .filter(|n| n.text_len > 0)
            .map(|n| String::from(n.text()))
    }

    /// The pilot-reported altitude entered for an aircraft, feet, if one was.
    pub fn reported_altitude_of(&self, address: u32) -> Option<i32> {
        self.note_of(address)
            .filter(|n| n.reported_hundreds > 0)
            .map(|n| i32::try_from(n.reported_hundreds * 100).unwrap_or(0))
    }

    /// Reads `QS` and `REPORTED`, the entries of the fourth line and of a reported altitude, from the words of a line
    /// without the aircraft they name. None when the first word is neither.
    pub(super) fn read_note_entry(words: &[&str]) -> Option<Result<What, String>> {
        match words {
            ["QS", text] => Some(
                flyout::check_free_text(text)
                    .map(|()| {
                        if *text == FREE_TEXT_CLEAR {
                            What::FreeTextClear
                        } else {
                            What::FreeText(String::from(*text))
                        }
                    })
                    .map_err(String::from),
            ),
            ["QS", ..] => Some(Err(String::from(flyout::FREE_TEXT_LENGTH))),
            ["REPORTED", n] => Some(
                n.parse::<u32>()
                    .ok()
                    .filter(|h| {
                        n.bytes().all(|b| b.is_ascii_digit())
                            && (REPORTED_MIN_HUNDREDS..=REPORTED_MAX_HUNDREDS).contains(h)
                    })
                    .map(What::ReportedAltitude)
                    .ok_or_else(|| {
                        format!(
                            "REPORTED TAKES {REPORTED_MIN_HUNDREDS} TO {REPORTED_MAX_HUNDREDS}, HUNDREDS OF FEET"
                        )
                    }),
            ),
            ["REPORTED", ..] => Some(Err(format!(
                "REPORTED TAKES {REPORTED_MIN_HUNDREDS} TO {REPORTED_MAX_HUNDREDS}, HUNDREDS OF FEET"
            ))),
            _ => None,
        }
    }

    /// Puts free text on an aircraft's fourth line, or takes it off.
    pub(super) fn apply_free_text(
        &mut self,
        address: u32,
        text: Option<&str>,
    ) -> Result<String, String> {
        self.require_owned(address)?;
        let Some(note) = self.note_mut(address) else {
            return Err(String::from("TOO MANY FOURTH LINES"));
        };
        match text {
            Some(text) => {
                note.text = [0; flyout::FREE_TEXT_MAX];
                for (slot, byte) in note.text.iter_mut().zip(text.bytes()) {
                    *slot = byte.to_ascii_uppercase();
                }
                note.text_len = text.len().min(flyout::FREE_TEXT_MAX);
            }
            None => note.text_len = 0,
        }
        if note.is_empty() {
            self.flyout.notes.retain(|n| n.address != address);
        }
        Ok(String::from("ACCEPTED"))
    }

    /// Enters a pilot-reported altitude for an aircraft with no Mode C altitude (JO 7110.65 5-13-4). It is a note under the
    /// block, marked `R`, and nothing else reads it: the tracker, the conflict alert and the other nets work from the
    /// altitudes the surveillance reports.
    pub(super) fn apply_reported_altitude(
        &mut self,
        address: u32,
        hundreds: u32,
    ) -> Result<String, String> {
        self.require_owned(address)?;
        if self.altitude_of(address) != NO_ALT {
            let name = self.name_of(address);
            return Err(format!(
                "{name} HAS A MODE C ALTITUDE. A REPORTED ALTITUDE IS ENTERED ONLY FOR AN AIRCRAFT WITH NONE"
            ));
        }
        let Some(note) = self.note_mut(address) else {
            return Err(String::from("TOO MANY REPORTED ALTITUDES"));
        };
        note.reported_hundreds = hundreds;
        Ok(String::from("ACCEPTED"))
    }

    /// Whether an aircraft holds fourth-line text: a handoff is not offered until it is taken off (JO 7110.65 5-4-10).
    pub(super) fn free_text_blocks_handoff(&self, address: u32) -> Result<(), String> {
        if self.free_text_of(address).is_some() {
            return Err(String::from(FREE_TEXT_BEFORE_HANDOFF));
        }
        Ok(())
    }

    // -- the frame -----------------------------------------------------------------------------------------------

    /// What an alert occupies on the last frame, for a flyout to keep clear of: every alert text, the conflict banner,
    /// and the blocks and symbols of the aircraft that hold an alert.
    pub fn alert_regions(&self) -> Vec<Rect> {
        let mut out: Vec<Rect> = Vec::new();
        let list = &self.display_list;
        for n in 0..list.texts.x.len() {
            if list.texts.colour.get(n) == Some(&palette::ALERT) && !text_at(list, n).is_empty() {
                let b = text_bounds(list, n, n + 1);
                out.push([b.x0, b.y0, b.x1, b.y1]);
            }
        }
        out.extend(self.banner_box);
        for mark in self.ca_block_marks() {
            if let Some(a) = self
                .drawn_aircraft
                .iter()
                .find(|a| a.address == mark.address)
            {
                out.extend(a.block.map(|b| grown(&b, 2)));
                out.push(grown(&symbol_box(a), 1));
            }
        }
        out
    }

    /// Lays out the open flyout beside its aircraft's block on the last frame: its rows and their boxes. False when the
    /// aircraft has no block on the frame or no place beside it is clear of the alerts.
    fn layout_flyout(&mut self) -> bool {
        let Some(open) = self.flyout.open.as_ref() else {
            return true;
        };
        let address = open.address;
        let Some(anchor) = self
            .drawn_aircraft
            .iter()
            .find(|a| a.address == open.address)
            .and_then(|a| a.block)
        else {
            return false;
        };
        let px = i32::from(self.sizes.block);
        let row_h = block_pitch(self.sizes.block) + 2;
        let rows = self.flyout_rows(open);
        let labels = rows.iter().map(|r| r.chars().count()).max().unwrap_or(4);
        let chars = i32::try_from(labels.max(11)).unwrap_or(11);
        let width = chars * px + 2 * PAD_PX;
        let height = i32::try_from(rows.len()).unwrap_or(0) * row_h + 2 * PAD_PX;
        let alerts = self.alert_regions();
        let bounds = [
            0,
            i32::try_from(self.header_px()).unwrap_or(SCOPE_TOP_PX),
            i32::try_from(self.frame_spec.width).unwrap_or(960),
            super::DEMO_CONSOLE_TOP_PX as i32,
        ];
        // The nearest alert text or banner, by the middle of it, decides the side.
        let from = ((anchor[0] + anchor[2]) / 2, (anchor[1] + anchor[3]) / 2);
        let nearest = alerts
            .iter()
            .map(|r| ((r[0] + r[2]) / 2, (r[1] + r[3]) / 2))
            .min_by_key(|&(x, y)| {
                let (dx, dy) = (i64::from(x - from.0), i64::from(y - from.1));
                dx * dx + dy * dy
            });
        // Clear of the other aircraft as well, so that a flyout hides no other block or symbol and a click on one of them is
        // still a click on it. Where there is no such place the flyout is not opened, and the answer says so.
        let mut crowded = alerts;
        for a in self.drawn_aircraft.iter().filter(|a| a.address != address) {
            crowded.extend(a.block.map(|b| grown(&b, 2)));
            crowded.push(grown(&symbol_box(a), 1));
        }
        let Some(rect) = flyout::place(&anchor, (width, height), &crowded, &bounds, nearest) else {
            return false;
        };
        let mut hits = Vec::new();
        let Some(open) = self.flyout.open.as_ref() else {
            return false;
        };
        let tabs = self.flyout_tabs(open);
        let mut y = rect[1] + PAD_PX;
        let inner = [rect[0] + PAD_PX, rect[2] - PAD_PX];
        // Row 0 is the title, the next the sections when there are some.
        y += row_h;
        if !tabs.is_empty() {
            let n = i32::try_from(tabs.len()).unwrap_or(1);
            let cell = (inner[1] - inner[0]) / n;
            for (k, section) in tabs.iter().enumerate() {
                let k = i32::try_from(k).unwrap_or(0);
                let r = [inner[0] + k * cell, y, inner[0] + (k + 1) * cell, y + row_h];
                hits.push((r, Hit::Tab(*section)));
            }
            y += row_h;
        }
        if let Some(scale) = self.scale_of(open) {
            let centre = open
                .centres
                .get(Self::centre_slot(open.section))
                .copied()
                .unwrap_or(0);
            hits.push(([inner[0], y, inner[1], y + row_h], Hit::Up));
            y += row_h;
            for value in scale.rows(centre, ROWS) {
                if let Some(v) = value {
                    let choice = match open.section {
                        Section::Assigned => Choice::Altitude(v),
                        Section::Reported => Choice::Reported(u32::try_from(v / 100).unwrap_or(0)),
                        Section::Heading => Choice::Heading(v),
                        _ => Choice::Speed(v),
                    };
                    hits.push(([inner[0], y, inner[1], y + row_h], Hit::Choice(choice)));
                }
                y += row_h;
            }
            hits.push(([inner[0], y, inner[1], y + row_h], Hit::Down));
        } else {
            for choice in [Choice::TextEntry, Choice::TextClear] {
                hits.push(([inner[0], y, inner[1], y + row_h], Hit::Choice(choice)));
                y += row_h;
            }
        }
        if let Some(open) = self.flyout.open.as_mut() {
            open.rect = Some(rect);
            open.hits = hits;
        }
        true
    }

    /// The sections of the open flyout, none when it has one.
    fn flyout_tabs(&self, open: &Open) -> Vec<Section> {
        match open.kind {
            Kind::Fourth => alloc::vec![Section::Heading, Section::Speed, Section::Text],
            Kind::Altitude if self.altitude_of(open.address) == NO_ALT => {
                alloc::vec![Section::Assigned, Section::Reported]
            }
            Kind::Altitude => Vec::new(),
        }
    }

    /// The text of each row of the flyout, for its size: the title, the sections, and the choices.
    fn flyout_rows(&self, open: &Open) -> Vec<String> {
        let mut rows = alloc::vec![self.flid_of(open.address)];
        if !self.flyout_tabs(open).is_empty() {
            rows.push(String::from("HDG SPD TXT"));
        }
        if self.scale_of(open).is_some() {
            rows.push(String::from("UP"));
            rows.extend((0..ROWS).map(|_| String::from("000")));
            rows.push(String::from("DOWN"));
        } else {
            rows.push(String::from("ENTER TEXT"));
            rows.push(String::from(FREE_TEXT_CLEAR));
        }
        rows
    }

    /// Draws the notes under the blocks and the open flyout into the overlay. True when the overlay holds anything,
    /// and the frame is to be drawn over with it.
    pub(super) fn draw_overlay(&mut self) -> Result<bool, DisplayError> {
        list_clear(&mut self.overlay);
        // The toolbar's band is under the header and over nothing of the scope.
        oa_display::core::toolbar::build_toolbar(&mut self.overlay, &self.bar)?;
        let bar = self.bar.height > 0;
        let size = self.sizes.block;
        let px = i32::from(size);
        // The aircraft that are on the scope and hold a note, in a row under the block.
        let mut rows: Vec<(Rect, String)> = Vec::new();
        for note in &self.flyout.notes {
            let Some(a) = self
                .drawn_aircraft
                .iter()
                .find(|a| a.address == note.address)
            else {
                continue;
            };
            let Some(block) = a.block else { continue };
            let mut words = String::new();
            if note.reported_hundreds > 0 && self.altitude_of(note.address) == NO_ALT {
                words.push_str(&format!("R{:03}", note.reported_hundreds));
            }
            if note.text_len > 0 {
                if !words.is_empty() {
                    words.push(' ');
                }
                words.push_str(note.text());
            }
            if words.is_empty() {
                continue;
            }
            let w = i32::try_from(words.chars().count()).unwrap_or(0) * px + 4;
            rows.push(([block[0], block[3], block[0] + w, block[3] + px + 4], words));
        }
        for (r, words) in &rows {
            push_rect(
                &mut self.overlay,
                (r[0] * 16, r[1] * 16),
                (r[2] * 16, r[3] * 16),
                palette::BACKGROUND,
                FILL,
            )?;
            push_text(
                &mut self.overlay,
                ((r[0] + 2) * 16, (r[1] + 2) * 16),
                size,
                ALIGN_LEFT,
                palette::TEXT,
                TEXT,
                words,
            )?;
        }
        // The flyout is laid out again each frame: its block may have moved since the last.
        if self.flyout.open.is_some() && !self.layout_flyout() {
            self.flyout.open = None;
        }
        let Some(open) = self.flyout.open.clone() else {
            return Ok(bar || !rows.is_empty());
        };
        let Some(rect) = open.rect else {
            return Ok(bar || !rows.is_empty());
        };
        let row_h = block_pitch(size) + 2;
        push_rect(
            &mut self.overlay,
            (rect[0] * 16, rect[1] * 16),
            (rect[2] * 16, rect[3] * 16),
            palette::BACKGROUND,
            FILL,
        )?;
        let corners = [
            (rect[0], rect[1]),
            (rect[2] - 1, rect[1]),
            (rect[2] - 1, rect[3] - 1),
            (rect[0], rect[3] - 1),
            (rect[0], rect[1]),
        ];
        for edge in corners.windows(2) {
            let [a, b] = edge else { continue };
            push_line(
                &mut self.overlay,
                (a.0 * 16, a.1 * 16),
                (b.0 * 16, b.1 * 16),
                palette::TEXT,
                LINES,
            )?;
        }
        let spoken: Vec<String> = open
            .hits
            .iter()
            .map(|(_, h)| self.hit_words(&open, *h))
            .collect();
        // The title, the name of the aircraft.
        let title = self.flid_of(open.address);
        push_text(
            &mut self.overlay,
            ((rect[0] + PAD_PX + 1) * 16, (rect[1] + PAD_PX + 1) * 16),
            size,
            ALIGN_LEFT,
            palette::DIM_TEXT,
            TEXT,
            &title,
        )?;
        for ((r, hit), said) in open.hits.iter().zip(&spoken) {
            let current = matches!(hit, Hit::Tab(s) if *s == open.section);
            let armed = matches!(hit, Hit::Choice(c) if open.armed == Some(*c));
            let (ink, fill) = if current || armed {
                (palette::BACKGROUND, true)
            } else {
                (palette::TEXT, false)
            };
            if fill {
                push_rect(
                    &mut self.overlay,
                    (r[0] * 16, r[1] * 16),
                    (r[2] * 16, r[3] * 16),
                    palette::TEXT,
                    FILL + 1,
                )?;
            }
            push_text(
                &mut self.overlay,
                ((r[0] + 2) * 16, (r[1] + (row_h - px) / 2) * 16),
                size,
                ALIGN_LEFT,
                ink,
                TEXT,
                said,
            )?;
        }
        Ok(true)
    }
}

fn section_name(section: Section) -> &'static str {
    match section {
        Section::Heading => "HDG",
        Section::Speed => "SPD",
        Section::Text => "TXT",
        Section::Assigned => "ASG",
        Section::Reported => "RPT",
    }
}

/// The box about an aircraft's symbol, as the selection mark draws it.
pub(super) fn symbol_box(a: &DrawnAircraft) -> Rect {
    let (sx, sy) = a.symbol;
    [sx - 11, sy - 11, sx + 11, sy + 11]
}
