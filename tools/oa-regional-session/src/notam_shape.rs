//! The shape a temporary flight restriction's text states (OA-DSP-207). Two wordings are read, a
//! circle about a position and a polygon of positions closed on its first. Anything else, and
//! anything wrong with either, gives no shape: the notice is then listed as not drawn.

use oa_airspace::core::geom::deg_to_e7;
use oa_field_codec::{CodecError, Dec, Enc};
use oa_fixm::parse_scaled;
use oa_geo::{wgs84, LatLon};

use crate::notam_sua::{altitude, str_decode, str_encode, Alt};

/// What both wordings begin with.
const LEAD: &str = "WI AN AREA DEFINED AS ";
/// The one exception a shape is still drawn under: more is then drawn than is restricted.
const WATERS: &str = "EXCLUDING AIRSPACE OVER INTERNATIONAL WATERS";
/// The most corners a polygon may state.
const MAX_CORNERS: usize = 64;
/// The most points of a drawn ring.
pub(crate) const MAX_POINTS: usize = 256;
const MAX_RADIUS_NM: f64 = 100.0;
/// The farthest a circle's drawn ring lies outside the circle.
const CHORD_NM: f64 = 0.05;
/// What keeps the middle of each side outside the circle too.
const OUTSIDE_M: f64 = 5.0;
const NM_M: f64 = 1852.0;

/// A position in 1e-7 degrees: latitude, longitude.
pub(crate) type Point = (i32, i32);

/// Why a text gives no shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// Neither wording.
    Wording,
    /// A position that does not parse, or with minutes or seconds of 60 or more.
    Coordinate,
    /// A radius that is not read, of 0, or over [`MAX_RADIUS_NM`].
    Radius,
    /// Two areas or two radius phrases.
    TwoShapes,
    /// Under 3 corners, over [`MAX_CORNERS`], not closed on its origin, or crossing itself.
    Polygon,
    /// An exception other than [`WATERS`] alone.
    Exception,
    /// The floor and ceiling after the shape.
    Limits,
}

/// Each reason, in the order of its number in the log record.
const REFUSED: [Refused; 7] = [
    Refused::Wording,
    Refused::Coordinate,
    Refused::Radius,
    Refused::TwoShapes,
    Refused::Polygon,
    Refused::Exception,
    Refused::Limits,
];

impl Refused {
    /// The console's words for why a restriction is not drawn.
    pub(crate) fn why(self) -> &'static str {
        match self {
            Refused::Wording => "NO SHAPE IN A WORDING READ",
            Refused::Coordinate => "A POSITION NOT READ",
            Refused::Radius => "A RADIUS NOT READ",
            Refused::TwoShapes => "TWO SHAPES",
            Refused::Polygon => "A POLYGON NOT READ",
            Refused::Exception => "AN EXCEPTION",
            Refused::Limits => "LIMITS NOT READ",
        }
    }
}

/// What a restriction's text gave; `None` for a notice that is none.
pub type Stated = Option<Result<Shape, Refused>>;

fn point_encode(point: Point, enc: &mut Enc) {
    enc.i32(point.0);
    enc.i32(point.1);
}

fn point_decode(dec: &mut Dec<'_>) -> Result<Point, CodecError> {
    Ok((dec.i32()?, dec.i32()?))
}

/// Appends a ring (a log record, a session's state).
pub(crate) fn ring_encode(ring: &[Point], enc: &mut Enc) {
    enc.usize(ring.len());
    for &point in ring {
        point_encode(point, enc);
    }
}

pub(crate) fn ring_decode(dec: &mut Dec<'_>) -> Result<Vec<Point>, CodecError> {
    let count = dec.len(MAX_POINTS, "notam ring")?;
    (0..count).map(|_| point_decode(dec)).collect()
}

pub(crate) fn limits_encode(limits: &Limits, enc: &mut Enc) {
    for (ft, above_ground) in [limits.at.0, limits.at.1] {
        enc.i32(ft);
        enc.bool(above_ground);
    }
    str_encode(&limits.stated, enc);
}

pub(crate) fn limits_decode(dec: &mut Dec<'_>) -> Result<Limits, CodecError> {
    Ok(Limits {
        at: ((dec.i32()?, dec.bool()?), (dec.i32()?, dec.bool()?)),
        stated: str_decode(dec, MAX_STATED)?,
    })
}

/// Appends what was read, so that a replay parses no text.
pub(crate) fn encode(stated: &Stated, enc: &mut Enc) {
    match stated {
        None => enc.u8(0),
        Some(Err(why)) => {
            enc.u8(1);
            enc.u8(*why as u8);
        }
        Some(Ok(shape)) => {
            enc.u8(2);
            ring_encode(&shape.ring, enc);
            limits_encode(&shape.limits, enc);
            enc.bool(shape.waters);
            enc.bool(shape.fix.is_some());
            if let Some(fix) = shape.fix {
                enc.raw(&fix.ident);
                enc.u16(fix.tenths);
                point_encode(fix.center, enc);
            }
        }
    }
}

pub(crate) fn decode(dec: &mut Dec<'_>) -> Result<Stated, CodecError> {
    let bad = CodecError::BadValue("notam shape");
    match dec.u8()? {
        0 => Ok(None),
        1 => Ok(Some(Err(*REFUSED
            .get(usize::from(dec.u8()?))
            .ok_or(bad)?))),
        2 => {
            let ring = ring_decode(dec)?;
            let limits = limits_decode(dec)?;
            let waters = dec.bool()?;
            let mut fix = None;
            if dec.bool()? {
                fix = Some(Fix {
                    ident: dec.arr()?,
                    tenths: dec.u16()?,
                    center: point_decode(dec)?,
                });
            }
            Ok(Some(Ok(Shape {
                ring,
                limits,
                waters,
                fix,
            })))
        }
        _ => Err(bad),
    }
}

/// The fix a circle's center is also given by: the fix and the distance from it in 0.1 NM.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; at most one a message.
pub struct Fix {
    pub ident: [u8; 3],
    pub tenths: u16,
    pub center: Point,
}

/// A restriction's floor and ceiling, and the words the notice states them in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; one per restriction held.
pub struct Limits {
    pub at: (Alt, Alt),
    pub stated: String,
}

/// The longest words of a floor and ceiling.
const MAX_STATED: usize = 64;

/// A shape as read.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived; at most one a message.
pub struct Shape {
    pub ring: Vec<Point>,
    pub limits: Limits,
    /// The text takes international waters out of what is drawn.
    pub waters: bool,
    pub fix: Option<Fix>,
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// `ddmmss` or `dddmmss`, with a fraction of a second or none, as degrees up to `most`.
fn angle(text: &str, degree_digits: usize, most: f64) -> Option<f64> {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, "0"));
    if whole.len() != degree_digits + 4 || !digits(whole) || !digits(fraction) {
        return None;
    }
    let part = |from: usize, to: usize| parse_scaled(whole.get(from..to)?.as_bytes(), 0);
    let degrees = part(0, degree_digits)?;
    let minutes = part(degree_digits, degree_digits + 2)?;
    // Seconds and their fraction, in millionths of a second.
    let millionths = parse_scaled(text.get(degree_digits + 2..)?.as_bytes(), 6)?;
    if minutes >= 60 || part(degree_digits + 2, degree_digits + 4)? >= 60 {
        return None;
    }
    let value = degrees as f64 + minutes as f64 / 60.0 + millionths as f64 / 3.6e9;
    (value <= most).then_some(value)
}

/// `295612N0900359W`.
fn position(word: &str) -> Option<Point> {
    let word = word.trim_end_matches([',', '.']);
    let north = word.find(['N', 'S'])?;
    let (lat, rest) = word.split_at_checked(north)?;
    let (hemisphere, lon) = rest.split_at_checked(1)?;
    let (lon, side) = lon.split_at_checked(lon.len().checked_sub(1)?)?;
    let lat = angle(lat, 2, 90.0)?;
    let lon = angle(lon, 3, 180.0)?;
    let lat = if hemisphere == "S" { -lat } else { lat };
    let lon = match side {
        "E" => lon,
        "W" => -lon,
        _ => return None,
    };
    Some((deg_to_e7(lat)?, deg_to_e7(lon)?))
}

/// The words of a text, with what stands in parentheses given apart from the word before it.
struct Words<'a> {
    rest: std::str::Split<'a, char>,
}

impl<'a> Words<'a> {
    fn next(&mut self) -> Option<&'a str> {
        self.rest.next()
    }

    /// The next word that is not in parentheses, and the first word of those passed over.
    fn past(&mut self) -> (Option<&'a str>, Option<&'a str>) {
        let mut noted = None;
        let mut inside = false;
        for word in self.rest.by_ref() {
            inside |= word.starts_with('(');
            if !inside {
                return (noted, Some(word));
            }
            noted = noted.or(Some(word));
            inside &= !word.ends_with(')');
        }
        (noted, None)
    }
}

/// `(ABC325006.2)`: the fix, its radial and the distance from it.
fn fix(noted: &str, center: Point) -> Option<Fix> {
    let inner = noted.strip_prefix('(')?.strip_suffix(')')?;
    let ident: [u8; 3] = inner.get(..3)?.as_bytes().try_into().ok()?;
    let radial = inner.get(3..6)?;
    let (whole, tenth) = inner
        .get(6..)?
        .split_once('.')
        .unwrap_or((inner.get(6..)?, "0"));
    if !ident.iter().all(u8::is_ascii_uppercase) || !digits(radial) || tenth.len() != 1 {
        return None;
    }
    let tenths = whole.parse::<u16>().ok()?.checked_mul(10)?;
    Some(Fix {
        ident,
        tenths: tenths.checked_add(tenth.parse().ok()?)?,
        center,
    })
}

/// The ring about `center`: its sides touch the circle from outside.
fn circle(center: Point, radius_nm: f64) -> Option<Vec<Point>> {
    let degrees = |v: i32| f64::from(v) * 1e-7;
    let center = LatLon::new(degrees(center.0), degrees(center.1)).ok()?;
    let radius = radius_nm * NM_M + OUTSIDE_M;
    let outer = |sides: u32| radius / oa_math::cos(std::f64::consts::PI / f64::from(sides));
    let most = u32::try_from(MAX_POINTS).ok()?;
    let sides = (8..most).find(|&n| outer(n) - radius_nm * NM_M <= CHORD_NM * NM_M)?;
    let point = |at: u32| {
        let bearing = 360.0 * f64::from(at) / f64::from(sides);
        let end = wgs84().direct(center, bearing, outer(sides)).ok()?.position;
        Some((deg_to_e7(end.lat())?, deg_to_e7(end.lon())?))
    };
    (0..sides).map(point).collect()
}

/// Whether the sides from `a` to `b` and from `c` to `d` have a point in common.
fn meet((a, b): (Point, Point), (c, d): (Point, Point)) -> bool {
    let turn = |p: Point, q: Point, r: Point| {
        let x = |to: Point| i128::from(to.1) - i128::from(p.1);
        let y = |to: Point| i128::from(to.0) - i128::from(p.0);
        i128::signum(x(q) * y(r) - y(q) * x(r))
    };
    let within = |p: Point, q: Point, r: Point| {
        r.0 >= p.0.min(q.0) && r.0 <= p.0.max(q.0) && r.1 >= p.1.min(q.1) && r.1 <= p.1.max(q.1)
    };
    let (abc, abd, cda, cdb) = (turn(a, b, c), turn(a, b, d), turn(c, d, a), turn(c, d, b));
    (abc != abd && cda != cdb && abc * abd * cda * cdb != 0)
        || (abc == 0 && within(a, b, c))
        || (abd == 0 && within(a, b, d))
        || (cda == 0 && within(c, d, a))
        || (cdb == 0 && within(c, d, b))
}

fn crosses_itself(ring: &[Point]) -> bool {
    let sides = || ring.iter().zip(ring.iter().cycle().skip(1));
    sides().enumerate().any(|(i, (&a, &b))| {
        // Sides beside each other share a corner and are not compared.
        let apart = sides().enumerate().skip(i + 2);
        let mut apart = apart.filter(|(j, _)| i != 0 || j + 1 != ring.len());
        apart.any(|(_, (&c, &d))| meet((a, b), (c, d)))
    })
}

fn polygon<'a>(
    first: &str,
    words: &mut Words<'a>,
) -> Result<(Vec<Point>, Option<&'a str>), Refused> {
    let mut ring = vec![position(first).ok_or(Refused::Coordinate)?];
    loop {
        let (_, joint) = words.past();
        if joint != Some("TO") {
            return Err(Refused::Polygon);
        }
        let mut word = words.next();
        if word == Some("THE") {
            word = words.next();
        }
        if word == Some("POINT") {
            let origin = |word: &str| word.trim_end_matches([',', '.']) == "ORIGIN";
            if words.next() != Some("OF") || !words.next().is_some_and(origin) {
                return Err(Refused::Polygon);
            }
            break;
        }
        let corner = position(word.ok_or(Refused::Polygon)?).ok_or(Refused::Coordinate)?;
        if ring.len() > MAX_CORNERS {
            return Err(Refused::Polygon);
        }
        ring.push(corner);
    }
    // One that states its first corner again before the origin has it once.
    if ring.len() > 1 && ring.first() == ring.last() {
        ring.pop();
    }
    if !(3..=MAX_CORNERS).contains(&ring.len()) || crosses_itself(&ring) {
        return Err(Refused::Polygon);
    }
    Ok((ring, words.next()))
}

/// The floor and ceiling that begin with the word `first`.
fn limits(first: &str, words: &mut Words<'_>) -> Option<Limits> {
    let above = |word: &str| matches!(word.trim_end_matches('.'), "AGL" | "MSL");
    let mut text = first.to_owned();
    // A limit above the ground is two words.
    for _ in 0..2 {
        let next = words.rest.clone().next();
        let wanted = !text.contains('-') || next.is_some_and(above);
        if let Some(next) = next.filter(|_| wanted) {
            text = format!("{text} {next}");
            words.next();
        }
    }
    let stated = text.trim_end_matches('.');
    let (low, high) = stated.split_once('-')?;
    Some(Limits {
        at: (altitude(low)?, altitude(high)?),
        stated: stated.to_owned(),
    })
}

/// Whether what follows a shape takes something out of it: `Ok(true)` for [`WATERS`] alone.
fn exception(after: &str) -> Result<bool, Refused> {
    let marks = after
        .split([' ', '.', ',', ':', ';'])
        .filter(|word| *word == "EXC" || word.starts_with("EXCLUD") || word.starts_with("EXCEPT"));
    let alone = |(_, rest): (&str, &str)| rest.is_empty() || rest.starts_with('.');
    match marks.count() {
        0 => Ok(false),
        1 if after.split_once(WATERS).is_some_and(alone) => Ok(true),
        _ => Err(Refused::Exception),
    }
}

/// The shape of a restriction's text, its spaces single.
pub(crate) fn read(text: &str) -> Result<Shape, Refused> {
    if text.matches(LEAD).count() > 1 || text.matches("RADIUS OF").count() > 1 {
        return Err(Refused::TwoShapes);
    }
    let (_, stated) = text.split_once(LEAD).ok_or(Refused::Wording)?;
    if stated.contains(" ARC ") {
        return Err(Refused::Wording);
    }
    let mut words = Words {
        rest: stated.split(' '),
    };
    let first = words.next().ok_or(Refused::Wording)?;
    let (ring, given, after) = if let Some(radius) = first.strip_suffix("NM") {
        if (words.next(), words.next()) != (Some("RADIUS"), Some("OF")) {
            return Err(Refused::Wording);
        }
        let thousandths = parse_scaled(radius.as_bytes(), 3);
        let radius = thousandths.map(|t| t as f64 / 1000.0);
        let radius = radius.filter(|&r| r > 0.0 && r <= MAX_RADIUS_NM);
        let radius = radius.ok_or(Refused::Radius)?;
        let center = words.next().and_then(position).ok_or(Refused::Coordinate)?;
        let (noted, after) = words.past();
        let ring = circle(center, radius).ok_or(Refused::Radius)?;
        (ring, noted.and_then(|noted| fix(noted, center)), after)
    } else if first.contains(['N', 'S']) && first.bytes().next().is_some_and(|b| b.is_ascii_digit())
    {
        let (ring, after) = polygon(first, &mut words)?;
        (ring, None, after)
    } else {
        return Err(Refused::Wording);
    };
    let limits = after
        .and_then(|first| limits(first, &mut words))
        .ok_or(Refused::Limits)?;
    let waters = exception(stated)?;
    Ok(Shape {
        ring,
        limits,
        waters,
        fix: given,
    })
}

#[cfg(test)]
#[path = "notam_shape_tests.rs"]
mod tests;
