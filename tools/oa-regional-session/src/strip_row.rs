//! The track-loss row of the status strip when it carries a raised level bust line (`ALT`), a raised
//! route line (`RTE`) or the holds notice (OA-DSP-118, OA-DSP-125, OA-DSP-126). One rule fits them
//! all; a row with none of them is not made here. Display only. Class: shell.
//!
//! The parts are, in order: the log lines, the ISR count, `ALT`, `RTE`, the holds notice, the route lines that
//! may give way (`RTE ENDED .. ROUTE CHANGED`, `ROUTE CHECK n PUT OFF`), then the other notices in
//! their order. The log lines, the lost-alert line, `ALT`, `RTE` and the holds notice are never
//! dropped. The row is fitted by the first step that makes it fit:
//!
//! 1. everything in full (up to three names on `ALT` and `RTE`);
//! 2. the parts that may give way dropped, last first, with `+N MORE NOTICES` as the last text,
//!    `N` being exactly the parts dropped;
//! 3. whole names taken off `RTE`, then off `ALT`, down to `RTE +n` and `ALT +n`;
//! 4. the lost-alert line, `ALT +n`, `RTE +n`, the holds notice, the count and the log lines in that order,
//!    cut at the row's end, so the cut falls on the log lines first.

use crate::route_conform::{names_line, RouteStatus, NAMES_SHOWN};

/// One text of the row and whether it may be dropped.
struct Part<'a> {
    text: std::borrow::Cow<'a, str>,
    keep: bool,
}

/// What the row is made of.
pub(crate) struct RowParts<'a> {
    /// The log-stopped and alert-end-not-audited lines.
    pub lead: Vec<String>,
    /// The ISR count (OA-DSP-140): directly after the lead lines, never dropped or cut by the fit.
    pub isr: Option<&'a str>,
    /// The aircraft with a level bust alert, in order.
    pub alt: &'a [String],
    /// The route conformance status.
    pub route: &'a RouteStatus,
    /// The holds notice.
    pub hold: Option<&'a str>,
    /// The other notices in today's order, each with whether it is never dropped (the lost alert).
    pub rest: Vec<(String, bool)>,
}

/// The row's text, at most `max` characters.
pub(crate) fn fit_row(parts: &RowParts<'_>, max: usize) -> String {
    let (mut alt_shown, mut rte_shown) = (
        parts.alt.len().min(NAMES_SHOWN),
        parts.route.raised.len().min(NAMES_SHOWN),
    );
    // Step 1 and 2: drop the parts that may give way, last first.
    let all = texts(parts, alt_shown, rte_shown);
    let mut kept: Vec<bool> = vec![true; all.len()];
    let mut dropped = 0;
    let joined = |kept: &[bool], dropped: usize, alt_shown: usize, rte_shown: usize| {
        let all = texts(parts, alt_shown, rte_shown);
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
    while joined(&kept, dropped, alt_shown, rte_shown).len() > max {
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
    // Step 3: whole names off RTE, then off ALT.
    while joined(&kept, dropped, alt_shown, rte_shown).len() > max {
        if rte_shown > 0 {
            rte_shown -= 1;
        } else if alt_shown > 0 {
            alt_shown -= 1;
        } else {
            break;
        }
    }
    let mut text = joined(&kept, dropped, alt_shown, rte_shown);
    if text.len() > max {
        // Step 4: the lost alert, ALT and RTE first, then the holds notice, the count and the log lines, cut
        // at the row's end, so the cut falls on what is least urgent.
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
    if !parts.alt.is_empty() {
        out.push(names_line("ALT", parts.alt, 0, ""));
    }
    if !parts.route.raised.is_empty() {
        out.push(names_line("RTE", &parts.route.raised, 0, ""));
    }
    out.extend(parts.hold.map(str::to_owned));
    if dropped > 0 {
        out.push(format!("+{dropped} MORE NOTICES"));
    }
    out.extend(parts.lead.iter().cloned());
    out.join(" | ")
}

/// The parts in order, with `alt_shown` and `rte_shown` names on the two lines.
fn texts<'a>(parts: &'a RowParts<'_>, alt_shown: usize, rte_shown: usize) -> Vec<Part<'a>> {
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
    if !parts.alt.is_empty() {
        out.push(Part {
            text: names_line("ALT", parts.alt, alt_shown, "").into(),
            keep: true,
        });
    }
    if !parts.route.raised.is_empty() {
        out.push(Part {
            text: names_line("RTE", &parts.route.raised, rte_shown, "").into(),
            keep: true,
        });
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
