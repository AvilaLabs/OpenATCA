//! The scorecard: a few figures per capture in a fixed order, so lanes measure the same way, and
//! a side-by-side of two cards. The capture list is a local file that is never committed.
use crate::score::ScoreReport;
use std::fmt::Write;

/// One capture of the list: a name, the file, and the ADS-B sensor names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub ads: String,
}

/// Lines of `name<TAB>path<TAB>ads`; blank lines and lines starting with `#` are skipped.
pub fn parse_list(text: &str) -> Result<Vec<Entry>, String> {
    let mut v = Vec::new();
    for (i, l) in text.lines().enumerate() {
        let l = l.trim_end();
        if l.trim().is_empty() || l.trim_start().starts_with('#') {
            continue;
        }
        let f: Vec<&str> = l.split('\t').collect();
        match f.as_slice() {
            [name, path, ads] if !name.is_empty() && !path.is_empty() => v.push(Entry {
                name: (*name).to_owned(),
                path: (*path).to_owned(),
                ads: (*ads).to_owned(),
            }),
            _ => {
                return Err(format!(
                    "line {}: expected name, path and ADS-B names separated by tabs",
                    i + 1
                ))
            }
        }
    }
    if v.is_empty() {
        return Err("the list names no capture".to_owned());
    }
    Ok(v)
}

/// A card value read back as a number.
fn num(s: &str) -> Option<f64> {
    let v: f64 = s.trim().parse().ok()?;
    v.is_finite().then_some(v)
}

fn per_h(n: u64, hours: f64) -> f64 {
    if hours > 0.0 {
        n as f64 / hours
    } else {
        0.0
    }
}

/// The figures of one scored run, in card order.
pub fn figures(r: &ScoreReport) -> Vec<(&'static str, String)> {
    let h = r.span_h;
    let lit = |coded: u64| {
        (coded as usize + r.stars_dups.extra_tracks + r.stars_dups.ads_extra_tracks) as f64
    };
    vec![
        ("position median m", format!("{:.1}", r.error_m.p50)),
        ("position p95 m", format!("{:.1}", r.error_m.p95)),
        (
            "update probability 5 NM (6 s), share of flights meeting the limit",
            format!("{:.4}", r.pu[0].meeting),
        ),
        (
            "update probability 5 NM (6 s), lowest flight",
            format!("{:.4}", r.pu[0].pu_min),
        ),
        (
            "update probability 3 NM (5 s), share of flights meeting the limit",
            format!("{:.4}", r.pu[1].meeting),
        ),
        (
            "update probability 3 NM (5 s), lowest flight",
            format!("{:.4}", r.pu[1].pu_min),
        ),
        ("swaps, strong, 12 s or less", r.swaps_near.to_string()),
        ("swaps, strong, longer", r.swaps_far.to_string()),
        (
            "duplicates, aircraft with one",
            r.aircraft_with_duplicates.to_string(),
        ),
        ("never tracked", r.never_tracked.to_string()),
        ("gaps over the gap limit", r.gaps_over.to_string()),
        (
            "R20 per hour, ADS-B truth, 9 NM",
            format!("{:.2}", per_h(r.r20_ads.near_9nm, h)),
        ),
        (
            "R20 per hour, ADS-B plus STARS truth, 9 NM",
            format!("{:.2}", per_h(r.r20_stars.near_9nm, h)),
        ),
        (
            "R20 per hour, read literally, 9 NM",
            format!(
                "{:.2}",
                if h > 0.0 {
                    lit(r.r20_stars.near_9nm_coded) / h
                } else {
                    0.0
                }
            ),
        ),
        ("wandering keys", r.wander_keys.to_string()),
        (
            "swap check, claims timed at no plot",
            r.swap_claims_no_plot.to_string(),
        ),
    ]
}

/// A block per run: a header line, then `figure<TAB>value`.
pub fn block(name: &str, r: &ScoreReport) -> String {
    let mut s = format!("== {name} ==\n");
    for (k, v) in figures(r) {
        let _ = writeln!(s, "{k}\t{v}");
    }
    s
}

fn parse_blocks(text: &str) -> Vec<(String, Vec<(String, String)>)> {
    let mut v: Vec<(String, Vec<(String, String)>)> = Vec::new();
    for l in text.lines() {
        if let Some(n) = l.strip_prefix("== ").and_then(|x| x.strip_suffix(" ==")) {
            v.push((n.to_owned(), Vec::new()));
        } else if let (Some((k, val)), Some(last)) = (l.split_once('\t'), v.last_mut()) {
            last.1.push((k.to_owned(), val.to_owned()));
        }
    }
    v
}

/// Two cards side by side: per capture, each figure with both values and the change when both are
/// numbers. A capture or figure in only one card is shown with `-` for the other.
pub fn diff(a: &str, b: &str) -> String {
    let (a, b) = (parse_blocks(a), parse_blocks(b));
    let mut names: Vec<&str> = a.iter().map(|x| x.0.as_str()).collect();
    for x in &b {
        if !names.contains(&x.0.as_str()) {
            names.push(x.0.as_str());
        }
    }
    let mut s = String::new();
    for n in names {
        let find = |v: &'_ [(String, Vec<(String, String)>)]| {
            v.iter()
                .find(|x| x.0 == n)
                .map(|x| x.1.clone())
                .unwrap_or_default()
        };
        let (fa, fb) = (find(&a), find(&b));
        let _ = writeln!(s, "== {n} ==\nfigure\tbefore\tafter\tchange");
        let mut keys: Vec<&str> = fa.iter().map(|x| x.0.as_str()).collect();
        for x in &fb {
            if !keys.contains(&x.0.as_str()) {
                keys.push(x.0.as_str());
            }
        }
        for k in keys {
            let va = fa.iter().find(|x| x.0 == k).map(|x| x.1.as_str());
            let vb = fb.iter().find(|x| x.0 == k).map(|x| x.1.as_str());
            let change = match (va.and_then(num), vb.and_then(num)) {
                (Some(x), Some(y)) if (y - x).abs() > 0.0 => format!("{:+.4}", y - x),
                (Some(_), Some(_)) => "same".to_owned(),
                _ => "-".to_owned(),
            };
            let _ = writeln!(
                s,
                "{k}\t{}\t{}\t{change}",
                va.unwrap_or("-"),
                vb.unwrap_or("-")
            );
        }
    }
    s
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing,
        clippy::field_reassign_with_default
    )]
    use super::*;

    // REQ: OA-PPB-011
    #[test]
    fn the_list_has_three_tab_separated_fields_and_skips_comments() {
        let v = parse_list("# local\n\nA\t/x/a.ppb\tADS\nB\t/x/b.ppb\tADB,ADS\n").unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!(
            v[1],
            Entry {
                name: "B".into(),
                path: "/x/b.ppb".into(),
                ads: "ADB,ADS".into()
            }
        );
        assert!(parse_list("A\t/x/a.ppb\n").is_err());
        assert!(parse_list("\tp\tADS\n").is_err());
        assert!(parse_list("# nothing\n").is_err());
    }

    // REQ: OA-PPB-011
    #[test]
    fn a_block_names_every_figure_once_in_order() {
        let mut r = ScoreReport::default();
        r.error_m.p50 = 12.34;
        r.swaps_near = 3;
        r.wander_keys = 2;
        r.span_h = 2.0;
        r.r20_ads.near_9nm = 10;
        let b = block("K", &r);
        assert!(b.starts_with("== K ==\nposition median m\t12.3\n"), "{b}");
        assert!(b.contains("swaps, strong, 12 s or less\t3\n"));
        assert!(b.contains("R20 per hour, ADS-B truth, 9 NM\t5.00\n"));
        assert!(b.contains("wandering keys\t2\n"));
        assert_eq!(figures(&r).len(), b.lines().count() - 1);
    }

    // REQ: OA-PPB-011
    #[test]
    fn the_literal_r20_adds_duplicates_to_the_coded_tracks() {
        let mut r = ScoreReport::default();
        r.span_h = 1.0;
        r.r20_stars.near_9nm = 9;
        r.r20_stars.near_9nm_coded = 4;
        r.stars_dups.extra_tracks = 3;
        r.stars_dups.ads_extra_tracks = 2;
        let b = block("K", &r);
        assert!(b.contains("read literally, 9 NM\t9.00\n"), "{b}");
    }

    // REQ: OA-PPB-011
    #[test]
    fn a_diff_shows_both_values_and_the_change() {
        let mut a = ScoreReport::default();
        let mut b = ScoreReport::default();
        a.swaps_near = 10;
        b.swaps_near = 7;
        a.wander_keys = 4;
        b.wander_keys = 4;
        let d = diff(&block("K", &a), &block("K", &b));
        assert!(
            d.contains("swaps, strong, 12 s or less\t10\t7\t-3.0000\n"),
            "{d}"
        );
        assert!(d.contains("wandering keys\t4\t4\tsame\n"), "{d}");
        // A capture in one card only.
        let d = diff(&block("K", &a), &block("S", &b));
        assert!(
            d.contains("== S ==") && d.contains("wandering keys\t-\t4\t-\n"),
            "{d}"
        );
        assert!(d.contains("wandering keys\t4\t-\t-\n"), "{d}");
    }
}
