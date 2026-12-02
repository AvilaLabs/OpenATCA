//! Shared builders for the tests. Synthetic geometry only.
#![allow(dead_code)]

use oa_sector_check::{
    check, check_unfiltered, EdgeRef, Finding, Input, Layer, Owner, Point, Report, Sector, Verdict,
    Volume,
};

/// The layer of the boundary and the volumes in most cases.
pub const L: Layer = Layer {
    floor_ft: 0,
    ceiling_ft: 1000,
};

/// A point at longitude `x` and latitude `y`.
pub fn pt(x: i32, y: i32) -> Point {
    Point { lat: y, lon: x }
}

/// A counter-clockwise rectangle.
pub fn rect(x0: i32, y0: i32, x1: i32, y1: i32) -> Vec<Point> {
    vec![pt(x0, y0), pt(x1, y0), pt(x1, y1), pt(x0, y1)]
}

/// A ring, a floor and a ceiling.
pub type Vol = (Vec<Point>, i32, i32);

/// A sector id and its volumes.
pub type Sec = (u32, Vec<Vol>);

/// One sector of one volume in the layer `L`.
pub fn one(id: u32, ring: Vec<Point>) -> Sec {
    (id, vec![(ring, 0, 1000)])
}

/// The boundary (in the layer `L`) and the sectors, owned.
pub struct Case {
    pub boundary: Vol,
    pub sectors: Vec<Sec>,
}

pub fn case(boundary: Vec<Point>, sectors: Vec<Sec>) -> Case {
    Case {
        boundary: (boundary, 0, 1000),
        sectors,
    }
}

impl Case {
    /// Runs the check with a list of `room` entries and returns the report and the stored findings.
    pub fn run(&self, near: u32, room: usize) -> (Report, Vec<Finding>) {
        self.run_mode(near, room, false)
    }

    /// As `run`, on the path without the range prefilters when `unfiltered`.
    pub fn run_mode(&self, near: u32, room: usize, unfiltered: bool) -> (Report, Vec<Finding>) {
        let vols: Vec<Vec<Volume<'_>>> = self
            .sectors
            .iter()
            .map(|(_, vs)| {
                vs.iter()
                    .map(|(ring, floor_ft, ceiling_ft)| Volume {
                        ring,
                        floor_ft: *floor_ft,
                        ceiling_ft: *ceiling_ft,
                    })
                    .collect()
            })
            .collect();
        let secs: Vec<Sector<'_>> = self
            .sectors
            .iter()
            .zip(vols.iter())
            .map(|((id, _), v)| Sector {
                id: *id,
                volumes: v,
            })
            .collect();
        let input = Input {
            boundary: Volume {
                ring: &self.boundary.0,
                floor_ft: self.boundary.1,
                ceiling_ft: self.boundary.2,
            },
            sectors: &secs,
        };
        let mut out = vec![Finding::FILLER; room];
        let report = if unfiltered {
            check_unfiltered(&input, near, &mut out)
        } else {
            check(&input, near, &mut out)
        };
        out.truncate(report.stored);
        (report, out)
    }

    /// The findings of a run with no near-miss distance and a long list.
    pub fn findings(&self) -> (Report, Vec<Finding>) {
        self.run(0, 1024)
    }
}

pub const BD: Owner = Owner::Boundary;

/// Volume 0 of sector `s`.
pub fn o(s: u32) -> Owner {
    Owner::Volume {
        sector: s,
        volume: 0,
    }
}

pub fn unm(layer: Layer, from: (i32, i32), to: (i32, i32), owner: Owner) -> Finding {
    Finding::UnmatchedEdge {
        layer,
        from: pt(from.0, from.1),
        to: pt(to.0, to.1),
        owner,
    }
}

pub fn rep(layer: Layer, from: (i32, i32), to: (i32, i32), first: Owner, second: Owner) -> Finding {
    Finding::RepeatedEdge {
        layer,
        from: pt(from.0, from.1),
        to: pt(to.0, to.1),
        first,
        second,
    }
}

pub fn er(owner: Owner, edge: u32) -> EdgeRef {
    EdgeRef { owner, edge }
}

/// Asserts a clean pass: no findings of any kind, and the layer check ran.
pub fn assert_pass(c: &Case) {
    let (r, f) = c.run(0, 16);
    assert_eq!(f, vec![]);
    assert_eq!(r.verdict, Verdict::Pass);
    assert_eq!(
        (r.stored, r.overflow, r.blocking, r.near_misses),
        (0, 0, 0, 0)
    );
    assert!(r.tiling_checked);
}

/// Asserts a failure with exactly these findings, none dropped.
pub fn assert_fail(c: &Case, expected: &[Finding]) {
    let (r, f) = c.run(0, 64);
    assert_eq!(f, expected);
    assert_eq!(r.verdict, Verdict::Fail);
    assert_eq!(r.stored, expected.len());
    assert_eq!(r.blocking, expected.len());
    assert_eq!((r.overflow, r.near_misses), (0, 0));
}
