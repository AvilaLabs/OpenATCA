#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use oa_airspace::core::geom::distance_e7;

use super::*;

/// An invented circle and square.
const CIRCLE: &str = "TEMPORARY FLIGHT RESTRICTIONS WI AN AREA DEFINED AS 5NM RADIUS OF \
410000N0870000W (QQQ090010.5) SFC-3000FT AGL EFFECTIVE 3003051000 UTC";
const SQUARE: &str = "TEMPORARY FLIGHT RESTRICTIONS WI AN AREA DEFINED AS 410000N0870000W \
(QQQ090010) TO 411000N0870000W TO 411000N0865000W TO 410000N0865000W TO POINT OF ORIGIN \
SFC-UNL";

// Derivation: every vertex and the middle of every side are at or outside the radius, and none is
// more than 0.05 NM outside it.
// REQ: OA-DSP-207
#[test]
fn a_circle_is_drawn_outside_the_true_one_and_within_the_chord_error() {
    for radius in ["0.3", "1", "5", "30", "100"] {
        let shape = read(&CIRCLE.replace("5NM", &format!("{radius}NM"))).unwrap();
        let radius_m = radius.parse::<f64>().unwrap() * NM_M;
        let ring = &shape.ring;
        assert!(ring.len() >= 8 && ring.len() < MAX_POINTS, "{}", ring.len());
        for (&a, &b) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            let middle = ((a.0 + b.0) / 2, (a.1 + b.1) / 2);
            for at in [a, middle] {
                let far = distance_e7(410_000_000, -870_000_000, at.0, at.1).unwrap();
                let over = far - radius_m;
                assert!((0.0..=CHORD_NM * NM_M).contains(&over), "{radius}: {over}");
            }
        }
    }
    let shape = read(CIRCLE).unwrap();
    let sfc = altitude("SFC").unwrap();
    assert_eq!(shape.limits.at, (sfc, (3000, true)));
    assert_eq!(shape.limits.stated, "SFC-3000FT AGL");
    let fix = shape.fix.unwrap();
    assert_eq!((&fix.ident, fix.tenths), (b"QQQ", 105));
    assert_eq!(fix.center, (410_000_000, -870_000_000));
}

// Derivation: 41 deg 10 min is 41.1666667 deg and 86 deg 50 min is 86.8333333 deg.
// REQ: OA-DSP-207
#[test]
fn a_polygon_is_its_corners_and_only_the_waters_are_taken_out() {
    let shape = read(SQUARE).unwrap();
    assert_eq!(shape.ring.len(), 4);
    let third = shape.ring[2];
    assert!((third.0 - 411_666_667).abs() <= 1 && (third.1 + 868_333_333).abs() <= 1);
    assert_eq!((shape.waters, shape.fix), (false, None));
    let waters = format!("{SQUARE} EFFECTIVE 3003051000 UTC. {WATERS}. CTC 1.");
    assert!(read(&waters).unwrap().waters);
    let closed = SQUARE.replace("TO POINT", "TO 410000N0870000W TO THE POINT");
    assert_eq!(read(&closed).unwrap().ring.len(), 4);
}

// REQ: OA-DSP-207
#[test]
fn anything_but_the_whole_of_a_wording_is_refused_with_its_reason() {
    let circle = |from: &str, to: &str| read(&CIRCLE.replace(from, to)).err();
    let square = |from: &str, to: &str| read(&SQUARE.replace(from, to)).err();
    for (got, why) in [
        (circle("WI AN AREA DEFINED AS", "WI"), Refused::Wording),
        (circle("RADIUS OF", "ARC OF"), Refused::Wording),
        (circle("410000N", "416000N"), Refused::Coordinate),
        (circle("0870000W", "0870068W"), Refused::Coordinate),
        (circle("0870000W", "0870000"), Refused::Coordinate),
        (
            square("0865000W TO POINT", "0865000 TO POINT"),
            Refused::Coordinate,
        ),
        (circle("5NM", "0NM"), Refused::Radius),
        (circle("5NM", "101NM"), Refused::Radius),
        (circle("UTC", "UTC AND 2NM RADIUS OF 1"), Refused::TwoShapes),
        (
            circle("UTC", "UTC WI AN AREA DEFINED AS 1"),
            Refused::TwoShapes,
        ),
        (
            square(" TO 411000N0865000W TO 410000N0865000W", ""),
            Refused::Polygon,
        ),
        (square("TO POINT OF ORIGIN ", ""), Refused::Polygon),
        (
            square(
                "411000N0865000W TO 410000N0865000W",
                "410000N0865000W TO 411000N0865000W",
            ),
            Refused::Polygon,
        ),
        (circle("UTC", "UTC EXC 1000FT"), Refused::Exception),
        (
            circle("UTC", "UTC. EXCEPT AS AUTHORIZED"),
            Refused::Exception,
        ),
        (
            circle("UTC", &format!("UTC {WATERS} AND PORTS")),
            Refused::Exception,
        ),
        (
            circle("UTC", &format!("UTC {WATERS}. EXC 1FT")),
            Refused::Exception,
        ),
        (
            circle("SFC-3000FT AGL", "AT OR BELOW 3000FT"),
            Refused::Limits,
        ),
    ] {
        assert_eq!(got, Some(why));
    }
    let corners: String = (0..65)
        .map(|n| format!("41{:02}00N0870000W TO ", n % 60))
        .collect();
    let many = format!("{LEAD}{corners}POINT OF ORIGIN SFC-UNL");
    assert_eq!(read(&many), Err(Refused::Polygon));
}
