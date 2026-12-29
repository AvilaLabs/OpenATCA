//! Air traffic control facilities of the airports: `ATC_BASE`. Only who provides approach
//! control is read.

use crate::row::{parse_rows, Row};
use crate::{NasrError, Parsed};
use std::io::BufRead;

/// A row of `ATC_BASE`: an airport, or a facility itself, and who provides its approach control.
#[derive(Clone, Debug, PartialEq, Eq)]
// A7.2: cold struct, size guard waived
pub struct AtcSite {
    /// 1-based line in the file.
    pub line: u64,
    /// `FACILITY_ID`: of an airport, its location identifier.
    pub facility_id: String,
    /// `SITE_NO`; `None` on the row of a facility that is no airport.
    pub site_no: Option<String>,
    /// `APCH_P_PROVIDER`.
    pub approach_primary: Option<String>,
    /// `APCH_S_PROVIDER`.
    pub approach_secondary: Option<String>,
}

/// Parses `ATC_BASE`.
pub fn parse_sites<R: BufRead>(source: &str, reader: R) -> Result<Parsed<AtcSite>, NasrError> {
    parse_rows(source, reader, |r: &Row| {
        Ok(AtcSite {
            line: r.line(),
            facility_id: r.req("FACILITY_ID")?,
            site_no: r.opt("SITE_NO")?,
            approach_primary: r.opt("APCH_P_PROVIDER")?,
            approach_secondary: r.opt("APCH_S_PROVIDER")?,
        })
    })
}
