//! The track-loss row of the status strip when it carries a raised level bust line (`ALT`), a raised
//! route line (`RTE`), a special use airspace line (`SUA`) or the holds notice (OA-DSP-118,
//! OA-DSP-125, OA-DSP-126, OA-DSP-202). One rule fits them all; a row with none of them is not made here. Display only. Class: shell.
//!
//! The parts are, in order: the log lines, the ISR count, `ALT`, `RTE`, `SUA`, the holds notice, the route lines that
//! may give way (`RTE ENDED .. ROUTE CHANGED`, `ROUTE CHECK n PUT OFF`), then the other notices in
//! their order. The log lines, the lost-alert line, `ALT`, `RTE`, `SUA` and the holds notice are never
//! dropped. The row is fitted by the first step that makes it fit:
//!
//! 1. everything in full (up to three names on each of `ALT`, `RTE` and `SUA`);
//! 2. the parts that may give way dropped, last first, with `+N MORE NOTICES` as the last text,
//!    `N` being exactly the parts dropped;
//! 3. whole names taken off `SUA`, then `RTE`, then `ALT`, down to `SUA +n`, `RTE +n` and `ALT +n`;
//! 4. the lost-alert line, the ISR count, `ALT +n`, `RTE +n`, `SUA +n`, the holds notice, the count and the log lines in that order,
//!    cut at the row's end, so the cut falls on the log lines first.

use crate::route_status::{names_line, RouteStatus, NAMES_SHOWN};

/// One text of the row and whether it may be dropped.
struct Part<'a> {
    text: std::borrow::Cow<'a, str>,
    keep: bool,
}

/// What the row is made of.
pub struct RowParts<'a> {
    /// The log-stopped and alert-end-not-audited lines.
    pub lead: Vec<String>,
    /// The ISR count (OA-DSP-140): directly after the lead lines, never dropped or cut by the fit.
    pub isr: Option<&'a str>,
    /// The aircraft with a level bust alert, in order.
    pub alt: &'a [String],
    /// The route conformance status.
    pub route: &'a RouteStatus,
    /// The aircraft with a special use airspace alert, in order.
    pub sua: &'a [String],
    /// The holds notice.
    pub hold: Option<&'a str>,
    /// The other notices in today's order, each with whether it is never dropped (the lost alert).
    pub rest: Vec<(String, bool)>,
}

/// The lines of names, most urgent first, each with its tag.
fn name_lines<'a>(parts: &'a RowParts<'_>) -> [(&'static str, &'a [String]); 3] {
    [
        ("ALT", parts.alt),
        ("RTE", &parts.route.raised),
        ("SUA", parts.sua),
    ]
}

/// Whether `row` holds the line of `tag` and `names` whole, with all of its names or fewer: the
/// line then names or counts every one of them.
pub fn holds_line(row: &str, tag: &str, names: &[String]) -> bool {
    !names.is_empty()
        && (0..=names.len().min(NAMES_SHOWN)).any(|shown| {
            let line = names_line(tag, names, shown, "");
            row.split(" | ").any(|part| part == line)
        })
}

/// The row's text, at most `max` characters.
pub fn fit_row(parts: &RowParts<'_>, max: usize) -> String {
    let mut shown = name_lines(parts).map(|(_, names)| names.len().min(NAMES_SHOWN));
    // Step 1 and 2: drop the parts that may give way, last first.
    let all = texts(parts, shown);
    let mut kept: Vec<bool> = vec![true; all.len()];
    let mut dropped = 0;
    let joined = |kept: &[bool], dropped: usize, shown: [usize; 3]| {
        let all = texts(parts, shown);
        let mut texts: Vec<&str> = all
            .iter()
            .zip(kept)
            .filter(|(_, keep)| **keep)
            .map(|(part, _)| part.text.as_ref())
            .collect();
        let more = format!("+{dropped} MORE NOTICES");
        if dropped > 0 {
            texts.push(&more);
        }
        texts.join(" | ")
    };
    while joined(&kept, dropped, shown).len() > max {
        let Some(at) = all
            .iter()
            .zip(&kept)
            .rposition(|(part, kept)| *kept && !part.keep)
        else {
            break;
        };
        if let Some(slot) = kept.get_mut(at) {
            *slot = false;
        }
        dropped += 1;
    }
    // Step 3: whole names off the last line that has any.
    while joined(&kept, dropped, shown).len() > max {
        let Some(names) = shown.iter_mut().rfind(|names| **names > 0) else {
            break;
        };
        *names -= 1;
    }
    let mut text = joined(&kept, dropped, shown);
    if text.len() > max {
        // Step 4: the lost alert and the lines of names first, then the holds notice, the count and
        // the log lines, cut at the row's end, so the cut falls on what is least urgent.
        text = last_resort(parts, dropped);
        text.truncate(max);
    }
    text
}

/// The parts that are never dropped, most urgent first, each at its shortest.
fn last_resort(parts: &RowParts<'_>, dropped: usize) -> String {
    let mut out: Vec<String> = parts
        .rest
        .iter()
        .filter(|(_, keep)| *keep)
        .map(|(text, _)| text.clone())
        .collect();
    out.extend(parts.isr.map(str::to_owned));
    for (tag, names) in name_lines(parts) {
        if !names.is_empty() {
            out.push(names_line(tag, names, 0, ""));
        }
    }
    out.extend(parts.hold.map(str::to_owned));
    if dropped > 0 {
        out.push(format!("+{dropped} MORE NOTICES"));
    }
    out.extend(parts.lead.iter().cloned());
    out.join(" | ")
}

/// The parts in order, with `shown` names on each of the lines of names.
fn texts<'a>(parts: &'a RowParts<'_>, shown: [usize; 3]) -> Vec<Part<'a>> {
    let mut out: Vec<Part<'a>> = parts
        .lead
        .iter()
        .map(|text| Part {
            text: text.as_str().into(),
            keep: true,
        })
        .collect();
    if let Some(isr) = parts.isr {
        out.push(Part {
            text: isr.into(),
            keep: true,
        });
    }
    for ((tag, names), shown) in name_lines(parts).into_iter().zip(shown) {
        if !names.is_empty() {
            out.push(Part {
                text: names_line(tag, names, shown, "").into(),
                keep: true,
            });
        }
    }
    if let Some(hold) = parts.hold {
        out.push(Part {
            text: hold.into(),
            keep: true,
        });
    }
    if !parts.route.changed.is_empty() {
        out.push(Part {
            text: names_line(
                "RTE ENDED",
                &parts.route.changed,
                parts.route.changed.len().min(NAMES_SHOWN),
                " ROUTE CHANGED",
            )
            .into(),
            keep: false,
        });
    }
    if parts.route.put_off > 0 {
        out.push(Part {
            text: format!("ROUTE CHECK {} PUT OFF", parts.route.put_off).into(),
            keep: false,
        });
    }
    out.extend(parts.rest.iter().map(|(text, keep)| Part {
        text: text.as_str().into(),
        keep: *keep,
    }));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // Derivation: "ALT A1 A2 | RTE B1 | SUA C1 C2 | HOLDS 1" is 9 + 3 + 6 + 3 + 9 + 3 + 7 = 40 characters.
    // With one less a name goes from the last of the three lines: "SUA C1 +1" is as long as "SUA C1 C2",
    // so both go ("SUA +2", 37). With one less again `RTE` gives up its name ("RTE +1" is as long as
    // "RTE B1"), then `ALT` its two ("ALT +2", 34), and then the cut falls on the holds notice.
    // REQ: OA-DSP-202
    #[test]
    fn names_go_from_the_sua_line_first_and_a_line_cut_short_is_not_held() {
        let names = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).into()).collect() };
        let (alt, sua) = (names(&["A1", "A2"]), names(&["C1", "C2"]));
        let route = RouteStatus {
            raised: names(&["B1"]),
            ..RouteStatus::default()
        };
        let parts = RowParts {
            lead: Vec::new(),
            isr: None,
            alt: &alt,
            route: &route,
            sua: &sua,
            hold: Some("HOLDS 1"),
            rest: Vec::new(),
        };
        for (max, row) in [
            (40, "ALT A1 A2 | RTE B1 | SUA C1 C2 | HOLDS 1"),
            (39, "ALT A1 A2 | RTE B1 | SUA +2 | HOLDS 1"),
            (36, "ALT +2 | RTE +1 | SUA +2 | HOLDS 1"),
            (33, "ALT +2 | RTE +1 | SUA +2 | HOLDS "),
        ] {
            assert_eq!(fit_row(&parts, max), row, "{max}");
            assert!(holds_line(row, "SUA", &sua), "{max}");
        }
        assert!(!holds_line("ALT +2 | RTE +1 | SUA +", "SUA", &sua));
        // "+1" of "+12" is another count, and a line that is not there names no one.
        let twelve = vec!["C1".to_owned(); 12];
        assert!(holds_line("RTE +1 | SUA +12", "SUA", &twelve));
        assert!(!holds_line("RTE +1 | SUA +1", "SUA", &twelve));
        assert!(!holds_line("SUA", "SUA", &[]));
    }
}
