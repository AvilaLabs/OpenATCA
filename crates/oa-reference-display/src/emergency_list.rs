//! The list of the emergencies a controller has marked (section 13 of the frame, OA-CA-098), in a
//! column of its own at the right of the status strip, above the radar picture and never on it.
//! It is drawn after every row the strip has, on the rows those leave free, so no strip line is
//! covered or cut: at most ten rows, a heading, the marks that fit with their details under the
//! selected aircraft's, and a counted line for the rest. A mark found on a track again comes
//! first, then the selected aircraft's, then those that want a controller's eye (no track, a
//! changed label, not yet passed by voice). The selected aircraft is never left out: where its
//! row does not fit, its short form of at most two rows stands for it. A line is broken between
//! words and never inside one. Where the strip leaves fewer than four rows for the column, one
//! line for the selected aircraft stands wherever it fits. A mark is presented only when its own
//! number and name are drawn; the counted ones are not. What is not stated reads NOT OBTAINED,
//! and fuel is shown as stated with its time, never counted down.

use crate::declutter::{alert_list_pitch, err, CA_LABEL_LAYER, CA_LIST_MARGIN_PX};
use crate::scope::DisplayScratch;
use oa_display::core::font::TextBounds;
use oa_display_interface as dif;
use oa_scope_core::frame::Replay;

/// The most rows of the list, its heading and its counted line with them.
pub const EMERGENCY_TEXT_ROWS: usize = 10;
/// The most characters of one row: the width of the column when the strip leaves it whole.
pub const EMERGENCY_ROW_BYTES: usize = 32;
/// The narrowest row a mark is listed in; a narrower column shows the count alone.
const EMERGENCY_MIN_CHARS: usize = 23;
/// The fewest rows a mark is listed in: the heading, a mark over two lines and the counted line.
const EMERGENCY_MIN_ROWS: usize = 4;
/// Pixels kept clear between the column and the strip's rows.
const SIDE_GAP_PX: i32 = 8;

/// `hhmmZ` of a time, `----Z` of none.
fn clock(ns: i64) -> String {
    if ns == i64::MIN {
        return "----Z".to_owned();
    }
    let seconds = ns.div_euclid(1_000_000_000).rem_euclid(86_400);
    format!("{:02}{:02}Z", seconds / 3600, seconds / 60 % 60)
}

/// The printable part of a zero or space padded name.
fn word(bytes: [u8; 8]) -> String {
    bytes
        .iter()
        .take_while(|b| b.is_ascii_graphic())
        .map(|b| char::from(*b))
        .collect()
}

/// `text` in lines of at most `width` characters, broken at spaces; a following line is indented.
/// `None` when a word does not fit a line.
fn wrap(text: &str, width: usize) -> Option<Vec<String>> {
    const INDENT: &str = "  ";
    let lead = text.len() - text.trim_start().len();
    let mut lines = Vec::new();
    let mut line = " ".repeat(lead);
    for word in text.split_whitespace() {
        let started = !line.trim_start().is_empty();
        if started && line.len() + 1 + word.len() > width {
            lines.push(std::mem::replace(&mut line, INDENT.to_owned()));
        }
        if !line.trim_start().is_empty() {
            line.push(' ');
        }
        line.push_str(word);
        if line.len() > width {
            return None;
        }
    }
    lines.push(line);
    Some(lines)
}

/// The callsign of a mark, or the key of its track where it has none.
fn who(e: &dif::EmergencyRecord) -> String {
    match word(e.callsign) {
        callsign if !callsign.is_empty() => callsign,
        _ if e.flags & dif::EMERGENCY_ON_TRACK != 0 => format!("{:06X}", e.key),
        _ => "NO CALLSIGN".to_owned(),
    }
}

/// A latitude and longitude as degrees to three places, with the hemisphere.
fn place(lat_e7: i32, lon_e7: i32) -> String {
    let part = |e7: i32, plus: char, minus: char| {
        let hemisphere = if e7 < 0 { minus } else { plus };
        format!("{:.3}{hemisphere}", f64::from(e7.unsigned_abs()) * 1.0e-7)
    };
    format!("{} {}", part(lat_e7, 'N', 'S'), part(lon_e7, 'E', 'W'))
}

/// The name of the track `key`: its callsign, or the key.
fn track_name(tracks: &[dif::TrackRecord], key: u32) -> String {
    tracks
        .iter()
        .find(|t| t.key == key)
        .map(|t| word(t.callsign))
        .filter(|callsign| !callsign.is_empty())
        .unwrap_or_else(|| format!("{key:06X}"))
}

/// Whether a mark on no track waits for the next report of the one it may be.
fn waits(e: &dif::EmergencyRecord) -> bool {
    e.flags & dif::EMERGENCY_ON_TRACK == 0
        && e.flags & dif::EMERGENCY_WAITS != 0
        && e.found_ns == i64::MIN
}

/// The words of a mark's own row, with what the other marks and the tracks of the frame add.
fn row(
    e: &dif::EmergencyRecord,
    all: &[dif::EmergencyRecord],
    tracks: &[dif::TrackRecord],
) -> String {
    let mut out = format!("E{}", e.id);
    let on = |e: &dif::EmergencyRecord| e.flags & dif::EMERGENCY_ON_TRACK != 0;
    if e.flags & dif::EMERGENCY_LABEL_CHANGED != 0 {
        let was = word(e.was);
        let now = match word(e.callsign) {
            callsign
                if !callsign.is_empty()
                    && (callsign != was || e.flags & dif::EMERGENCY_OF_FLIGHT != 0) =>
            {
                callsign
            }
            _ => "NO FLIGHT".to_owned(),
        };
        out += &if now == was {
            format!(" NOW {now} AGAIN: CHECK AIRCRAFT")
        } else {
            format!(" NOW {now}, WAS {was}: CHECK AIRCRAFT")
        };
    } else {
        out += &format!(" {}", who(e));
    }
    out += &format!(" {} {}", word(e.marked_by), clock(e.marked_ns));
    // A name no flight had, on no track since.
    let typed = !on(e) && e.flags & (dif::EMERGENCY_OF_FLIGHT | dif::EMERGENCY_HAS_POSITION) == 0;
    if e.plans > 0 {
        let s = if e.plans == 1 { "" } else { "S" };
        out += &format!(" {} FLIGHT PLAN{s}: WHICH?,", e.plans);
    } else if typed {
        out += " NO FLIGHT PLAN,";
    }
    if !on(e) {
        out += " NO TRACK";
        if e.flags & dif::EMERGENCY_HAS_POSITION != 0 {
            out += &format!(
                ", LAST {} {} {}FT",
                clock(e.position_ns),
                place(e.lat_e7, e.lon_e7),
                e.alt_ft
            );
        } else if !typed {
            out += ", POSITION NOT KNOWN";
        }
        // A typed name too may be an aircraft of the frame that says it.
        if e.key != 0 {
            out += &format!(" MAY BE {}", track_name(tracks, e.key));
        } else if e.possible > 0 {
            out += &format!(" {} POSSIBLE", e.possible);
        }
        if waits(e) {
            out += ", WAITS FOR REPORT";
        }
    }
    // One track or one flight on two marks, else only one name: what the frame says of it.
    let others = || all.iter().filter(|o| o.id != e.id);
    let same = |o: &&dif::EmergencyRecord| {
        (on(e) && on(o) && o.key == e.key)
            || (e.flags & o.flags & dif::EMERGENCY_OF_FLIGHT != 0 && e.gufi == o.gufi)
    };
    let namesake = |o: &&dif::EmergencyRecord| e.callsign != [0; 8] && o.callsign == e.callsign;
    if let Some(other) = others().find(same) {
        out += &format!(" SAME AS E{}", other.id);
    } else if let Some(other) = others().find(namesake) {
        out += &format!(" SAME NAME AS E{}", other.id);
    }
    if e.found_ns != i64::MIN {
        let what = if e.flags & dif::EMERGENCY_FIRST_TRACK != 0 {
            "ON TRACK"
        } else {
            "FOUND AGAIN"
        };
        out += &format!(" {what} {}", clock(e.found_ns));
    }
    if e.flags & dif::EMERGENCY_VOICE_DUE != 0 {
        // By the name of the flight to pass, which the mark may no longer have.
        let flight = match word(e.pass) {
            name if name.is_empty() => "NO CALLSIGN".to_owned(),
            name => name,
        };
        out += &format!(" PASS {flight} TO {} BY VOICE", word(e.to));
        if e.more_passes > 0 {
            out += &format!(" +{} MORE TO PASS", e.more_passes);
        }
    }
    out
}

/// The short form of a mark: its number and name, fuel, persons, and whether it is on no track,
/// waits for a report of one or wants checking.
fn short(e: &dif::EmergencyRecord) -> String {
    let stated = |n: &dif::EmergencyNumber| {
        if n.value == dif::NOT_OBTAINED {
            "?".to_owned()
        } else {
            n.value.to_string()
        }
    };
    let mut line = format!(
        "E{} {} FUEL {} POB {}",
        e.id,
        who(e),
        stated(&e.fuel_minutes),
        stated(&e.persons)
    );
    let off = e.flags & dif::EMERGENCY_ON_TRACK == 0;
    let check = e.flags & dif::EMERGENCY_LABEL_CHANGED != 0 || e.found_ns != i64::MIN;
    // Both together are written short, so that the form stays in two of the narrowest rows.
    line += match (off, check) {
        (true, true) => " NO TRK CHECK",
        (true, false) if waits(e) => " NO TRK WAITS",
        (true, false) => " NO TRACK",
        (false, true) => " CHECK",
        (false, false) => "",
    };
    line
}

/// The aircraft type, said on the selected mark's own row so that it takes no row from the
/// details.
fn aircraft_type(e: &dif::EmergencyRecord) -> String {
    if e.aircraft_type.text.is_empty() {
        " TYPE NOT OBTAINED".to_owned()
    } else {
        format!(" TYPE {}", e.aircraft_type.text.as_str())
    }
}

/// The details of a mark, one entry each.
fn details(e: &dif::EmergencyRecord) -> [String; 4] {
    let text = |name: &str, t: &dif::EmergencyText| {
        if t.text.is_empty() {
            format!("  {name} NOT OBTAINED")
        } else if t.at_ns == i64::MIN {
            format!("  {name} {}", t.text.as_str())
        } else {
            format!("  {name} {} AT {}", t.text.as_str(), clock(t.at_ns))
        }
    };
    let number = |name: &str, unit: &str, n: &dif::EmergencyNumber| {
        if n.value == dif::NOT_OBTAINED {
            format!("  {name} NOT OBTAINED")
        } else {
            format!("  {name} {}{unit} AT {}", n.value, clock(n.at_ns))
        }
    };
    [
        number("FUEL", " MIN", &e.fuel_minutes),
        number("PERSONS", "", &e.persons),
        text("NATURE", &e.nature),
        text("DESIRES", &e.wishes),
    ]
}

/// The order of the list: those found on a track again, the selected aircraft's, those that want
/// a controller's eye, then the rest.
fn rank(e: &dif::EmergencyRecord) -> u8 {
    let wants = dif::EMERGENCY_LABEL_CHANGED | dif::EMERGENCY_VOICE_DUE;
    if e.found_ns != i64::MIN {
        0
    } else if e.flags & dif::EMERGENCY_SELECTED != 0 {
        1
    } else if e.flags & dif::EMERGENCY_ON_TRACK == 0 || e.flags & wants != 0 {
        2
    } else {
        3
    }
}

fn ordered(emergencies: &[dif::EmergencyRecord]) -> impl Iterator<Item = &dif::EmergencyRecord> {
    (0..4).flat_map(move |r| emergencies.iter().filter(move |e| rank(e) == r))
}

fn selected(e: &dif::EmergencyRecord) -> bool {
    e.flags & dif::EMERGENCY_SELECTED != 0
}

/// What the list draws: its rows, and the alert keys of the marks that have a row of their own.
#[derive(Default)]
struct Listing {
    rows: Vec<String>,
    listed: Vec<u32>,
}

/// The heading, which says when the picture is withheld.
fn heading(emergencies: &[dif::EmergencyRecord], width: usize) -> String {
    let total = emergencies.len();
    let withheld = emergencies
        .iter()
        .any(|e| e.flags & dif::EMERGENCY_WITHHELD != 0);
    if !withheld {
        return format!("EMERGENCY {total}");
    }
    let long = format!("EMERGENCY {total} PICTURE WITHHELD");
    if long.len() <= width {
        long
    } else {
        format!("{total} EMERG PIC WITHHELD")
    }
}

/// The rows of the list, at most `limit` of them: each selected mark has the room of its short
/// form kept, as far as the rows go, so no other mark takes it, and the first of them also has
/// its details.
fn placed(
    emergencies: &[dif::EmergencyRecord],
    tracks: &[dif::TrackRecord],
    width: usize,
    limit: usize,
) -> Listing {
    let mut out = Listing {
        rows: vec![heading(emergencies, width)],
        listed: Vec::new(),
    };
    let brief = |e: &dif::EmergencyRecord| wrap(&short(e), width).unwrap_or_else(|| vec![short(e)]);
    let mut kept: usize = emergencies
        .iter()
        .filter(|e| selected(e))
        .map(|e| brief(e).len())
        .sum();
    let mut detailed = false;
    let mut full = false;
    for e in ordered(emergencies) {
        let mine_first = selected(e) && !detailed;
        if selected(e) {
            kept = kept.saturating_sub(brief(e).len());
        }
        let mut own = row(e, emergencies, tracks);
        if mine_first {
            own += &aircraft_type(e);
        }
        let room = limit.saturating_sub(out.rows.len() + kept);
        let fits = wrap(&own, width).filter(|lines| lines.len() <= room);
        if mine_first {
            detailed = true;
            let items = details(e);
            let mut lines = match fits {
                Some(lines) => lines,
                None => brief(e),
            };
            let room = room.saturating_sub(lines.len());
            let mut added: Vec<String> = Vec::new();
            for (n, item) in items.iter().enumerate() {
                let spare = room.saturating_sub(usize::from(n + 1 < items.len()));
                let next = wrap(item, width).filter(|l| added.len() + l.len() <= spare);
                let Some(next) = next else {
                    if added.len() < room {
                        added.push(format!("  +{} DETAILS NOT SHOWN", items.len() - n));
                    }
                    break;
                };
                added.extend(next);
            }
            lines.append(&mut added);
            if out.rows.len() + lines.len() <= limit {
                out.rows.append(&mut lines);
                out.listed.push(e.alert_key);
            }
        } else if selected(e) {
            let mut lines = fits.unwrap_or_else(|| brief(e));
            if out.rows.len() + lines.len() <= limit {
                out.rows.append(&mut lines);
                out.listed.push(e.alert_key);
            }
        } else if let Some(mut lines) = fits.filter(|_| !full) {
            out.rows.append(&mut lines);
            out.listed.push(e.alert_key);
        } else {
            // What follows in the order does not jump this one.
            full = true;
        }
    }
    out
}

/// The list for `height` rows of `width` characters, `height` at least [`EMERGENCY_MIN_ROWS`]. A
/// mark it gives no row of its own is in the count.
fn rows(
    emergencies: &[dif::EmergencyRecord],
    tracks: &[dif::TrackRecord],
    width: usize,
    height: usize,
) -> Listing {
    let total = emergencies.len();
    let all = placed(emergencies, tracks, width, height);
    if all.listed.len() == total {
        return all;
    }
    // The last row is kept for the count.
    let mut out = placed(emergencies, tracks, width, height.saturating_sub(1));
    let rest = total - out.listed.len();
    // With a row less the selected mark says less, which can leave room for every mark.
    if rest > 0 {
        // A selected mark with no row is counted by its number too, as far as the row goes.
        let mut line = format!("+{rest} MORE");
        let unlisted =
            |e: &&dif::EmergencyRecord| selected(e) && !out.listed.contains(&e.alert_key);
        for e in emergencies.iter().filter(unlisted) {
            let number = format!(" E{}", e.id);
            if line.len() + number.len() > width {
                break;
            }
            line += &number;
        }
        out.rows.push(line);
    }
    out
}

/// The one line that stands for the list where the column has no room: the selected aircraft, or
/// the first in the list's order, in its short form with the count of the others.
fn one_line(emergencies: &[dif::EmergencyRecord]) -> Option<(String, u32)> {
    let e = emergencies
        .iter()
        .find(|e| selected(e))
        .or_else(|| ordered(emergencies).next())?;
    let mut line = short(e);
    if emergencies.len() > 1 {
        line += &format!(" +{}", emergencies.len() - 1);
    }
    Some((line, e.alert_key))
}

/// The bounds of every row of text drawn so far.
fn drawn(list: &oa_display::core::list::DisplayList) -> Vec<TextBounds> {
    let t = &list.texts;
    t.x.iter()
        .zip(&t.y)
        .zip(&t.align)
        .zip(t.size.iter().zip(&t.len))
        .filter_map(|(((&x, &y), &align), (&size, &len))| {
            let chars = usize::try_from(len).ok().filter(|c| *c > 0)?;
            Some(oa_display::core::font::text_block_bounds_px(
                (x, y),
                size,
                align,
                chars,
                1,
                0,
            ))
        })
        .collect()
}

/// The strip as the list finds it.
struct Strip {
    texts: Vec<TextBounds>,
    /// The right edge of the column.
    edge: i32,
    radar_top: i32,
    pitch: i32,
    advance: i32,
}

impl Strip {
    /// The farthest right a row of text reaches into the height of a row at `y`; a row's own
    /// bounds reach two pixels above and below its height.
    fn taken(&self, y: i32) -> i32 {
        self.texts
            .iter()
            .filter(|b| b.y0 < y + self.pitch + 2 && b.y1 > y - 2)
            .map(|b| b.x1)
            .fold(0, i32::max)
    }

    /// The room of the column: the top of each row it may use, top first, and the characters a
    /// row may have. It begins under the rows of the map legend (those within `legend` of the
    /// top) that reach into it, and takes each height of the strip that no text takes too far
    /// across for a mark to be listed there.
    fn column(&self, legend: i32) -> (Vec<i32>, usize) {
        let widest = i32::try_from(EMERGENCY_ROW_BYTES).unwrap_or(0) * self.advance;
        // Two pixels clear of the legend, and two for the padding of the first row's bounds.
        let mut y = self
            .texts
            .iter()
            .filter(|b| b.y1 <= legend && b.x1 > self.edge - widest)
            .map(|b| b.y1)
            .fold(CA_LIST_MARGIN_PX, i32::max)
            + 4;
        let mut rows = Vec::with_capacity(EMERGENCY_TEXT_ROWS);
        let mut chars = EMERGENCY_ROW_BYTES;
        while y + self.pitch <= self.radar_top && rows.len() < EMERGENCY_TEXT_ROWS {
            let free = (self.edge - self.taken(y)).max(0) / self.advance.max(1);
            let free = usize::try_from(free).unwrap_or(0);
            if free >= EMERGENCY_MIN_CHARS {
                rows.push(y);
                chars = chars.min(free);
                y += self.pitch;
            } else {
                y += 2;
            }
        }
        (rows, chars)
    }

    /// Where a line of `chars` characters fits anywhere in the strip: its left edge and top.
    fn anywhere(&self, chars: usize) -> Option<(i32, i32)> {
        let width = i32::try_from(chars).ok()?.checked_mul(self.advance)?;
        (0..=self.radar_top - self.pitch)
            .rev()
            .step_by(2)
            .find_map(|y| {
                let left = self.edge - width;
                (self.taken(y) <= left).then_some((left, y))
            })
    }
}

/// Draws the list in its column, after every row the strip has, and notes in `scratch` the alert
/// keys the picture presents: every mark, listed or counted.
pub(crate) fn draw_emergency_list(
    scope: &mut Replay,
    scratch: &mut DisplayScratch,
    frame: &dif::PresentationFrame,
    sizes: &oa_display::core::profile::TextSizes,
) -> Result<(), String> {
    let (list, projection) = (&mut scope.list, &scope.view.proj);
    scratch.emergencies_listed.clear();
    if frame.emergencies.is_empty() {
        return Ok(());
    }
    let pitch = alert_list_pitch(sizes.alert_list)?;
    let legend = i32::try_from(oa_display::core::scene::legend_strip_px(sizes).map_err(err)?)
        .map_err(|_| "legend strip")?;
    let width_px = i32::try_from(projection.width).map_err(|_| "scope width")?;
    let strip = Strip {
        texts: drawn(list),
        edge: width_px - CA_LIST_MARGIN_PX - SIDE_GAP_PX,
        radar_top: i32::try_from(projection.top_inset).map_err(|_| "scope inset")?,
        pitch,
        advance: i32::from(sizes.alert_list) * oa_display::core::font::ADVANCE
            / oa_display::core::font::CAP_HEIGHT,
    };
    let (texts, listed) = composed(&strip, legend, width_px, &frame.emergencies, &frame.tracks)?;
    for (text, x, y) in &texts {
        oa_display::core::list::push_text(
            list,
            (x * 16, y * 16),
            sizes.alert_list,
            oa_display::core::list::ALIGN_LEFT,
            oa_display::core::palette::ALERT,
            CA_LABEL_LAYER,
            text,
        )
        .map_err(err)?;
    }
    scratch.emergencies_listed.extend(listed);
    Ok(())
}

/// The rows to draw, each with its left edge and top, and the alert keys they present.
type Composed = (Vec<(String, i32, i32)>, Vec<u32>);

/// The list on a strip `width_px` wide: its column, or the one line where the strip leaves none.
fn composed(
    strip: &Strip,
    legend: i32,
    width_px: i32,
    emergencies: &[dif::EmergencyRecord],
    tracks: &[dif::TrackRecord],
) -> Result<Composed, String> {
    let (slots, chars) = strip.column(legend);
    if slots.len() >= EMERGENCY_MIN_ROWS {
        let left = width_px
            - CA_LIST_MARGIN_PX
            - i32::try_from(chars).map_err(|_| "emergency list width")? * strip.advance;
        let listing = rows(emergencies, tracks, chars, slots.len());
        let texts = listing.rows.into_iter().zip(slots);
        return Ok((
            texts.map(|(text, y)| (text, left, y)).collect(),
            listing.listed,
        ));
    }
    let Some((mut line, key)) = one_line(emergencies) else {
        return Ok((Vec::new(), Vec::new()));
    };
    // Where no place takes the whole line, its number and name still stand. With no place even
    // for them, nothing of the list is presented and the report says so.
    let mut place = strip.anywhere(line.len());
    if place.is_none() {
        line = line.split(" FUEL ").next().unwrap_or_default().to_owned();
        place = strip.anywhere(line.len());
    }
    Ok(match place {
        Some((left, y)) => (vec![(line, left, y)], vec![key]),
        None => (Vec::new(), Vec::new()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Derivation: a strip row that reaches across the column stands in the middle of it. The
    // column takes the rows above it and goes on below, to all ten.
    // REQ: OA-CA-098
    #[test]
    fn the_column_goes_on_below_a_row_that_reaches_into_it() {
        let wide = TextBounds {
            x0: 6,
            y0: 98,
            x1: 1194,
            y1: 118,
        };
        let strip = Strip {
            texts: vec![wide],
            edge: 1194,
            radar_top: 284,
            pitch: 16,
            advance: 10,
        };
        let (rows, _) = strip.column(40);
        assert_eq!(rows.len(), EMERGENCY_TEXT_ROWS, "{rows:?}");
        assert!(rows.iter().any(|&y| y + 16 <= 100), "{rows:?}");
        assert!(rows.iter().any(|&y| y >= 116), "{rows:?}");
        for y in rows {
            assert!(y + 18 <= wide.y0 || y - 2 >= wide.y1, "covers the row: {y}");
        }
    }

    // Derivation: rows reach across the column over its whole height but for one gap. Fewer than
    // four rows are left, and the one line for the selected aircraft, with number, callsign, fuel
    // and persons and the count of the others, stands in the gap.
    // REQ: OA-CA-098
    #[test]
    fn with_no_column_the_selected_aircraft_still_has_a_line() {
        let row = |y0: i32, y1: i32| TextBounds {
            x0: 6,
            y0,
            x1: 1194,
            y1,
        };
        let strip = Strip {
            texts: vec![row(0, 200), row(220, 284)],
            edge: 1194,
            radar_top: 284,
            pitch: 16,
            advance: 10,
        };
        assert!(strip.column(0).0.len() < EMERGENCY_MIN_ROWS);
        let mut marks = vec![dif::EmergencyRecord::default(); 3];
        for (id, mark) in marks.iter_mut().enumerate() {
            mark.id = u32::try_from(id + 1).unwrap_or(0);
            mark.fuel_minutes.value = dif::NOT_OBTAINED;
            mark.persons.value = dif::NOT_OBTAINED;
            mark.found_ns = i64::MIN;
        }
        if let Some(mark) = marks.last_mut() {
            mark.flags = dif::EMERGENCY_SELECTED;
            mark.callsign = *b"UAL101\0\0";
            mark.fuel_minutes.value = 45;
        }
        let (line, _) = one_line(&marks).unwrap_or_default();
        assert_eq!(line, "E3 UAL101 FUEL 45 POB ? NO TRACK +2");
        let (left, y) = strip.anywhere(line.len()).unwrap_or((0, 0));
        assert!(y >= 202 && y + 18 <= 220, "{y}");
        assert!(left >= 0 && left + 350 <= 1194, "{left}");
    }

    /// The longest legal mark: the longest texts and numbers, every flag that adds words, a key
    /// for a name where it has no callsign.
    fn longest(id: u32, at: u32) -> dif::EmergencyRecord {
        let mut text = dif::EmergencyText::default();
        text.text.set("SMOKE IN COCKPIT AND CABIN, FIRE");
        let number = dif::EmergencyNumber {
            value: 999,
            at_ns: 0,
            by: *b"SECTOR1\0",
        };
        let mut kind = dif::EmergencyText::default();
        kind.text.set("B77W");
        let flags = [
            dif::EMERGENCY_ON_TRACK | dif::EMERGENCY_VOICE_DUE,
            dif::EMERGENCY_HAS_POSITION | dif::EMERGENCY_LABEL_CHANGED | dif::EMERGENCY_VOICE_DUE,
            dif::EMERGENCY_ON_TRACK | dif::EMERGENCY_WITHHELD,
        ];
        dif::EmergencyRecord {
            id,
            flags: flags.get((at % 3) as usize).copied().unwrap_or(0),
            key: 0x7FFF_FFFF,
            alert_key: 1000 + id,
            callsign: *b"WWW9999W",
            was: *b"MMM8888M",
            marked_by: *b"SECTOR1\0",
            to: *b"ZZZZZZZZ",
            found_ns: if at % 7 == 3 { 0 } else { i64::MIN },
            lat_e7: -900_000_000,
            lon_e7: -1_800_000_000,
            alt_ft: 99_999,
            aircraft_type: kind,
            nature: text,
            wishes: text,
            fuel_minutes: number,
            persons: number,
            ..dif::EmergencyRecord::default()
        }
    }

    // Derivation: every count of marks to 32, every height of the column from four rows to ten and
    // the one line below that, every width it may have, the selected aircraft at each end and in
    // the middle of the table, and the longest legal texts. The list never has more rows than the
    // column; the selected one has a row with its number and name; a mark is listed exactly when a
    // row begins with its number; the rest are in the count.
    // REQ: OA-CA-098
    #[test]
    fn the_selected_mark_is_never_left_out_and_what_is_listed_is_what_is_drawn() {
        for total in 1..=32_u32 {
            for chosen in [None, Some(1), Some(total.div_ceil(2)), Some(total)] {
                for shift in 0..3 {
                    let mut marks: Vec<_> = (1..=total).map(|id| longest(id, id + shift)).collect();
                    if let Some(mark) = chosen.and_then(|id| marks.get_mut(id as usize - 1)) {
                        mark.flags |= dif::EMERGENCY_SELECTED;
                    }
                    for width in EMERGENCY_MIN_CHARS..=EMERGENCY_ROW_BYTES {
                        for height in EMERGENCY_MIN_ROWS..=EMERGENCY_TEXT_ROWS {
                            check(&marks, chosen, width, height);
                        }
                    }
                    let (line, key) = one_line(&marks).unwrap_or_default();
                    let id = chosen.unwrap_or(key - 1000);
                    assert_eq!(key, 1000 + id, "{line}");
                    assert!(line.starts_with(&format!("E{id} ")), "{line}");
                }
            }
        }
    }

    fn check(marks: &[dif::EmergencyRecord], chosen: Option<u32>, width: usize, height: usize) {
        let out = rows(marks, &[], width, height);
        let at = format!(
            "{} {chosen:?} {width}x{height}: {:?}",
            marks.len(),
            out.rows
        );
        assert!(out.rows.len() <= height, "{at}");
        assert!(out.rows.iter().all(|r| r.len() <= width), "{at}");
        let numbered: Vec<u32> = out
            .rows
            .iter()
            .skip(1)
            .filter_map(|r| r.strip_prefix('E')?.split_once(' ')?.0.parse().ok())
            .map(|id: u32| 1000 + id)
            .collect();
        assert_eq!(numbered, out.listed, "{at}");
        if let Some(id) = chosen {
            assert!(out.listed.contains(&(1000 + id)), "{at}");
        }
        let rest = marks.len() - out.listed.len();
        let counted = out.rows.iter().find(|r| r.ends_with(" MORE"));
        assert_eq!(
            counted.cloned(),
            (rest > 0).then(|| format!("+{rest} MORE")),
            "{at}"
        );
    }

    // Derivation: three marks: one on its track, one found again, and one on no track
    // that may be one of the frame's. The found one is first, and the last says what it may be.
    // REQ: OA-CA-098
    #[test]
    fn a_mark_found_again_is_first_and_one_off_its_track_says_what_it_may_be() {
        let mark = |id, flags, key, found_ns| dif::EmergencyRecord {
            id,
            flags,
            key,
            found_ns,
            alert_key: 1000 + id,
            ..dif::EmergencyRecord::default()
        };
        let marks = [
            mark(1, dif::EMERGENCY_ON_TRACK, 7, i64::MIN),
            mark(2, dif::EMERGENCY_ON_TRACK, 8, 0),
            mark(3, 0, 0x00AB_CDEF, i64::MIN),
        ];
        let out = rows(&marks, &[], EMERGENCY_ROW_BYTES, EMERGENCY_TEXT_ROWS);
        assert_eq!(out.listed.first(), Some(&1002), "{:?}", out.rows);
        let words = out.rows.join(" ");
        let text = words.split_whitespace().collect::<Vec<_>>().join(" ");
        assert!(text.contains("MAY BE ABCDEF"), "{text}");
    }

    // Derivation: a mark now called DAL202 whose pass due is of UAL101, with one more due: the
    // line passes UAL101 by name and counts the other.
    // REQ: OA-CA-099
    #[test]
    fn a_pass_is_listed_by_the_name_of_its_flight() {
        let mark = dif::EmergencyRecord {
            id: 1,
            flags: dif::EMERGENCY_ON_TRACK | dif::EMERGENCY_VOICE_DUE,
            callsign: *b"DAL202\0\0",
            pass: *b"UAL101\0\0",
            to: *b"ZKC\0\0\0\0\0",
            more_passes: 1,
            found_ns: i64::MIN,
            ..dif::EmergencyRecord::default()
        };
        let text = row(&mark, &[mark], &[]);
        assert!(
            text.contains(" PASS UAL101 TO ZKC BY VOICE +1 MORE TO PASS"),
            "{text}"
        );
    }

    // Derivation: the mark may be the track 000007 and goes on it by itself once a report of it is
    // read: its row says so. The bit with `found_ns` is another thing, the first track.
    // REQ: OA-CA-097
    #[test]
    fn a_mark_that_waits_for_a_report_says_so() {
        let mark = dif::EmergencyRecord {
            id: 1,
            flags: dif::EMERGENCY_OF_FLIGHT | dif::EMERGENCY_WAITS,
            key: 7,
            found_ns: i64::MIN,
            ..dif::EmergencyRecord::default()
        };
        let text = row(&mark, &[mark], &[]);
        assert!(text.contains(" MAY BE 000007, WAITS FOR REPORT"), "{text}");
        assert!(short(&mark).ends_with(" NO TRK WAITS"));
        let again = dif::EmergencyRecord {
            flags: mark.flags | dif::EMERGENCY_LABEL_CHANGED,
            callsign: *b"UAL101\0\0",
            was: *b"UAL101\0\0",
            ..mark
        };
        assert!(row(&again, &[again], &[]).contains(" NOW UAL101 AGAIN: CHECK AIRCRAFT"));
        assert!(short(&again).ends_with(" NO TRK CHECK"));
        let on = dif::EmergencyRecord {
            flags: mark.flags | dif::EMERGENCY_ON_TRACK,
            found_ns: 0,
            ..mark
        };
        assert!(!row(&on, &[on], &[]).contains("WAITS"));
    }

    // Derivation: a flight's mark and the typed name of a pilot with no plan, and a flight's mark
    // on its first track: the typed one says there is no flight plan, the first track is not said
    // to be found again, and two marks of one flight where one has had no track name each other.
    // REQ: OA-CA-098
    #[test]
    fn a_typed_name_a_first_track_and_one_aircraft_twice_are_said_as_they_are() {
        let of_flight = dif::EMERGENCY_OF_FLIGHT;
        let on = dif::EMERGENCY_ON_TRACK | dif::EMERGENCY_HAS_POSITION;
        let mark = |id, flags, gufi, found_ns| dif::EmergencyRecord {
            id,
            flags,
            gufi: [gufi; 16],
            found_ns,
            alert_key: 1000 + id,
            ..dif::EmergencyRecord::default()
        };
        let first = of_flight | on | dif::EMERGENCY_FIRST_TRACK;
        let marks = [
            mark(1, of_flight, 1, i64::MIN),
            mark(2, of_flight | on, 1, i64::MIN),
            mark(3, 0, 0, i64::MIN),
            mark(4, first, 2, 0),
        ];
        let text = |id: u32| {
            marks
                .iter()
                .find(|m| m.id == id)
                .map_or_else(String::new, |m| row(m, &marks, &[]))
        };
        assert!(
            text(1).contains("NO TRACK, POSITION NOT KNOWN SAME AS E2"),
            "{}",
            text(1)
        );
        assert!(text(2).ends_with(" SAME AS E1"), "{}", text(2));
        assert!(text(3).contains("NO FLIGHT PLAN, NO TRACK"), "{}", text(3));
        assert!(!text(3).contains("SAME AS"), "{}", text(3));
        assert!(text(4).contains(" ON TRACK 0000Z"), "{}", text(4));
    }

    // Derivation: three marks are selected. Each has its short form where the rows hold them, the
    // first with its details after it in what is left; with rows for fewer, those left out are in
    // the count by their numbers.
    // REQ: OA-CA-098
    #[test]
    fn every_selected_mark_keeps_its_short_form_as_far_as_the_rows_go() {
        let mut marks: Vec<_> = (1..=5_u32).map(|id| longest(id, id)).collect();
        for mark in marks.iter_mut().skip(2) {
            mark.flags |= dif::EMERGENCY_SELECTED;
            mark.found_ns = i64::MIN;
        }
        let out = rows(&marks, &[], EMERGENCY_ROW_BYTES, EMERGENCY_TEXT_ROWS);
        for id in [3, 4, 5] {
            assert!(out.listed.contains(&(1000 + id)), "{id}: {:?}", out.rows);
        }
        let out = rows(&marks, &[], EMERGENCY_ROW_BYTES, EMERGENCY_MIN_ROWS);
        assert!(out.rows.len() <= EMERGENCY_MIN_ROWS, "{:?}", out.rows);
        let left: Vec<u32> = [3, 4, 5]
            .into_iter()
            .filter(|id| !out.listed.contains(&(1000 + id)))
            .collect();
        assert!(!left.is_empty(), "{:?}", out.rows);
        let count = out.rows.last().cloned().unwrap_or_default();
        for id in left {
            assert!(count.contains(&format!(" E{id}")), "{:?}", out.rows);
        }
    }

    // Derivation: every text size the scope takes, 100 to 250 per cent, on a 1200 by 604 picture
    // with nothing else on the strip and with rows across all but its lowest line: the selected
    // aircraft's number and name are drawn, and are what is reported.
    // REQ: OA-CA-098
    #[test]
    #[allow(clippy::unwrap_used)]
    fn the_selected_mark_stands_at_every_text_size() {
        use oa_display::core::profile::text_sizes_scaled;
        for percent in (100..=250).step_by(10) {
            let sizes = text_sizes_scaled(percent).unwrap();
            let pitch = alert_list_pitch(sizes.alert_list).unwrap();
            let advance = i32::from(sizes.alert_list) * oa_display::core::font::ADVANCE
                / oa_display::core::font::CAP_HEIGHT;
            let radar_top = crate::setup::scope_top_inset_px(&sizes, 604).unwrap();
            let radar_top = i32::try_from(radar_top).unwrap();
            let across = TextBounds {
                x0: 0,
                y0: 0,
                x1: 1200,
                y1: radar_top - pitch - 8,
            };
            for texts in [Vec::new(), vec![across]] {
                let strip = Strip {
                    texts,
                    edge: 1200 - CA_LIST_MARGIN_PX - SIDE_GAP_PX,
                    radar_top,
                    pitch,
                    advance,
                };
                for total in [1, 2, 32] {
                    let mut marks: Vec<_> = (1..=total).map(|id| longest(id, id)).collect();
                    marks.last_mut().unwrap().flags |= dif::EMERGENCY_SELECTED;
                    let (drawn, listed) = composed(&strip, 40, 1200, &marks, &[]).unwrap();
                    let at = format!("{percent} {total}: {drawn:?}");
                    assert!(listed.contains(&(1000 + total)), "{at}");
                    let own = format!("E{total} ");
                    assert!(drawn.iter().any(|(t, _, _)| t.starts_with(&own)), "{at}");
                    for (_, left, y) in &drawn {
                        assert!(*left >= 0 && y + pitch <= radar_top, "{at}");
                    }
                }
            }
        }
    }
}
