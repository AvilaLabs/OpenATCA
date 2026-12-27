//! What the STDDS and SFDPS recordings publish, counted from the recordings themselves
//! (docs/design/SHADOW_COMPARISON.md, "What each feed publishes"). The census prints element
//! and field names, counts and the values of small code fields (a status word, a handoff event);
//! it prints no callsign, address, position or time of any message.

use crate::feeds::{element_names, read_sfdps, read_stdds, root_name, ReadCounts, Window};
use oa_fixm::{code_str, Field, ALL_FIELDS, FIELD_NAMES};
use oa_stdds::TAIS_FIELD_NAMES;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::PathBuf;

/// Most distinct values kept per tallied field; a field with more is not a code field.
const MAX_VALUES: usize = 40;

fn tally(map: &mut BTreeMap<String, u64>, value: String) {
    if let Some(c) = map.get_mut(&value) {
        *c += 1;
    } else if map.len() < MAX_VALUES {
        map.insert(value, 1);
    } else {
        *map.entry("(other values)".to_string()).or_insert(0) += 1;
    }
}

fn values_line(out: &mut String, name: &str, map: &BTreeMap<String, u64>) {
    let _ = write!(out, "values\t{name}");
    for (v, c) in map {
        let _ = write!(out, "\t{v}={c}");
    }
    out.push('\n');
}

fn counts_lines(out: &mut String, c: &ReadCounts) {
    let _ = writeln!(
        out,
        "frames in window\t{}\tdamaged\t{}\tunreadable\t{}",
        c.frames_in_window, c.damaged_frames, c.unreadable
    );
    let _ = writeln!(
        out,
        "first frame ns\t{}\tlast frame ns\t{}",
        c.first_ns.unwrap_or(0),
        c.last_ns.unwrap_or(0)
    );
}

/// The census of the STDDS recordings in the window.
pub fn stdds_census(files: &[PathBuf], window: Window) -> Result<String, String> {
    let mut status: BTreeMap<String, u64> = BTreeMap::new();
    let mut plan_status: BTreeMap<String, u64> = BTreeMap::new();
    let mut plan_type: BTreeMap<String, u64> = BTreeMap::new();
    let mut rec_type: BTreeMap<String, u64> = BTreeMap::new();
    let mut src: BTreeMap<String, u64> = BTreeMap::new();
    let (mut records, mut with_acid, mut with_addr, mut with_assigned) = (0u64, 0u64, 0u64, 0u64);
    let mut ocr: BTreeMap<String, u64> = BTreeMap::new();
    let mut cps_centre: BTreeMap<String, u64> = BTreeMap::new();
    let mut with_gufi = 0u64;
    let mut roots: BTreeMap<String, u64> = BTreeMap::new();
    let mut other_elements: BTreeMap<String, u64> = BTreeMap::new();
    let (counts, stats) = read_stdds(
        files,
        window,
        &mut |r, s, text, _| {
            records += 1;
            tally(
                &mut ocr,
                crate::feeds::tag_text(text, "ocr").map_or("none".to_string(), |t| {
                    String::from_utf8_lossy(t).into_owned()
                }),
            );
            tally(
                &mut cps_centre,
                if crate::feeds::tag_text(text, "cps") == Some(b"C") {
                    "C (centre)"
                } else if crate::feeds::tag_text(text, "cps").is_some() {
                    "a position symbol"
                } else {
                    "none"
                }
                .to_string(),
            );
            with_gufi += u64::from(crate::feeds::tag_text(text, "sfdpsGufi").is_some());
            tally(&mut status, code_str(&r.track_status).to_string());
            tally(&mut plan_status, code_str(&r.plan_status).to_string());
            tally(&mut plan_type, code_str(&r.plan_type).to_string());
            tally(&mut rec_type, code_str(&r.rec_type).to_string());
            tally(&mut src, code_str(&s).to_string());
            with_acid += u64::from(r.acid.first().is_some_and(|b| *b != 0));
            with_addr += u64::from(r.mode_s_addr.is_some_and(|a| a != 0));
            with_assigned += u64::from(r.assigned_alt_ft.is_some());
        },
        &mut |kind, payload| {
            let name = oa_stdds::kind_name(kind);
            tally(&mut roots, format!("{name} root {}", root_name(payload)));
            if kind == oa_stdds::Kind::TaisOther {
                for e in element_names(payload) {
                    tally(&mut other_elements, e);
                }
            }
        },
    )?;
    let mut out = String::from("STDDS\n");
    counts_lines(&mut out, &counts);
    let _ = writeln!(
        out,
        "messages\t{}\tTAIS records\t{records}\twith a flight plan acid\t{with_acid}\twith a nonzero Mode S address\t{with_addr}\twith an assigned altitude\t{with_assigned}",
        stats.messages
    );
    for (name, n) in oa_stdds::KIND_NAMES.iter().zip(stats.kinds.iter()) {
        if *n > 0 {
            let _ = writeln!(out, "kind\t{name}\t{n}");
        }
    }
    out.push_str("field\trecords with it present\trefused\n");
    for (i, name) in TAIS_FIELD_NAMES.iter().enumerate() {
        let _ = writeln!(
            out,
            "{name}\t{}\t{}",
            stats.tais_present.get(i).copied().unwrap_or(0),
            stats.tais_errors.get(i).copied().unwrap_or(0)
        );
    }
    for (name, v) in ["pseudo", "frozen", "new", "adsb", "coast"]
        .iter()
        .zip(stats.tais_flags.iter())
    {
        let _ = writeln!(out, "flag\t{name}\tfalse={}\ttrue={}", v[0], v[1]);
    }
    for (p, n) in &stats.skipped {
        let _ = writeln!(out, "known but not read\t{p}\t{n}");
    }
    for u in &stats.unknown {
        let _ = writeln!(out, "unknown element\t{}\t{}", u.text, u.count);
    }
    let _ = writeln!(out, "unknown element overflow\t{}", stats.unknown_overflow);
    for (r, n) in &stats.unknown_roots {
        let _ = writeln!(out, "unknown root\t{r}\t{n}");
    }
    let _ = writeln!(out, "records with enhancedData/sfdpsGufi\t{with_gufi}");
    values_line(
        &mut out,
        "flightPlan/ocr (read from the record text, not by the parser)",
        &ocr,
    );
    values_line(
        &mut out,
        "flightPlan/cps (centre or a position symbol)",
        &cps_centre,
    );
    values_line(&mut out, "track/status", &status);
    values_line(&mut out, "flightPlan/status", &plan_status);
    values_line(&mut out, "flightPlan/type", &plan_type);
    values_line(&mut out, "recType", &rec_type);
    values_line(&mut out, "src", &src);
    values_line(
        &mut out,
        "root of a message that is not a TAIS track record",
        &roots,
    );
    values_line(
        &mut out,
        "element names inside the TAIS-namespace messages that are not track records",
        &other_elements,
    );
    Ok(out)
}

/// The census of the SFDPS recordings in the window.
pub fn sfdps_census(files: &[PathBuf], window: Window) -> Result<String, String> {
    let mut present = [0u64; oa_fixm::FIELD_COUNT];
    let mut centre: BTreeMap<String, u64> = BTreeMap::new();
    let mut source: BTreeMap<String, u64> = BTreeMap::new();
    let mut handoff: BTreeMap<String, u64> = BTreeMap::new();
    let mut form: BTreeMap<String, u64> = BTreeMap::new();
    let mut status: BTreeMap<String, u64> = BTreeMap::new();
    let mut rows = 0u64;
    let (counts, stats) = read_sfdps(files, window, &mut |ev, _| {
        for row in 0..ev.len {
            rows += 1;
            for f in ALL_FIELDS {
                if oa_fixm::has_field(ev, row, f) {
                    if let Some(c) = present.get_mut(f as usize) {
                        *c += 1;
                    }
                }
            }
            tally(
                &mut centre,
                ev.centre
                    .get(row)
                    .map(|c| code_str(c).to_string())
                    .unwrap_or_default(),
            );
            tally(
                &mut source,
                ev.source
                    .get(row)
                    .map(|c| code_str(c).to_string())
                    .unwrap_or_default(),
            );
            if oa_fixm::has_field(ev, row, Field::HandoffEvent) {
                tally(
                    &mut handoff,
                    ev.handoff_event.get(row).copied().unwrap_or(0).to_string(),
                );
            }
            tally(
                &mut form,
                ev.assigned_form.get(row).copied().unwrap_or(0).to_string(),
            );
            tally(
                &mut status,
                ev.status.get(row).copied().unwrap_or(0).to_string(),
            );
        }
    })?;
    let mut out = String::from("SFDPS\n");
    counts_lines(&mut out, &counts);
    let _ = writeln!(out, "messages\t{}\trows\t{rows}", stats.messages);
    out.push_str("field\trows with it present\trefused\n");
    for (i, name) in FIELD_NAMES.iter().enumerate() {
        let _ = writeln!(
            out,
            "{name}\t{}\t{}",
            present.get(i).copied().unwrap_or(0),
            stats.field_errors.get(i).copied().unwrap_or(0)
        );
    }
    for u in &stats.unknown {
        let _ = writeln!(
            out,
            "unknown {}\t{}\t{}",
            if u.is_attr { "attribute" } else { "element" },
            oa_fixm::unknown_text(u),
            u.count
        );
    }
    let _ = writeln!(
        out,
        "unknown overflow\t{}\tunknown elements\t{}\tunknown attributes\t{}",
        stats.unknown_overflow, stats.unknown_elements, stats.unknown_attributes
    );
    values_line(&mut out, "centre", &centre);
    values_line(&mut out, "source", &source);
    values_line(&mut out, "handoff event code (1 initiation, 2 acceptance, 3 update, 4 retraction, 5 failure, 6 take control)", &handoff);
    values_line(
        &mut out,
        "assigned altitude form (1 simple, 2 vfrPlus, 3 vfr, 4 block, 5 at fix, 0 none)",
        &form,
    );
    values_line(
        &mut out,
        "plan status (1 proposed, 2 active, 3 completed, 4 cancelled, 5 dropped)",
        &status,
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-MEAS-010
    #[test]
    fn a_tally_keeps_forty_values_and_counts_the_rest_apart() {
        let mut m = BTreeMap::new();
        for i in 0..50 {
            tally(&mut m, i.to_string());
        }
        tally(&mut m, "3".to_string());
        assert_eq!(m.len(), MAX_VALUES + 1);
        assert_eq!(m.get("3"), Some(&2));
        assert_eq!(m.get("(other values)"), Some(&10));
    }
}
