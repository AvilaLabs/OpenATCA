//! The tracking-error alerts of the nuisance measurement by cause, and each cause's share of the open
//! alerts of a frame (row w2-72). A measurement only: nothing here changes an alert.
//!
//! An alert is a tracking error when the nuisance categories put it there (a doubt flag at the cycle
//! it opened, and judged not needed on the recorded reports). Its cause is the first of four
//! properties it has, in this order, and `other` when it has none:
//!
//! 1. one aircraft: the alert carries `AF_SAME_AIRCRAFT` (the tracker gave one aircraft another key),
//!    or at its first second the two recorded positions are under [`ONE_AIRCRAFT_H_M`] apart and
//!    their altitudes differ by at most [`ONE_AIRCRAFT_DZ_FT`];
//! 2. position jump: either aircraft's consecutive recorded reports, in the [`WINDOW_NS`] up to the
//!    alert's start, moved over [`JUMP_MIN_M`] at over [`JUMP_KT`] (the hard cap of the tracker for an
//!    ordinary category, `oa_adsb_model::speed::CAP_ORDINARY_KT`);
//! 3. altitude error: either aircraft's consecutive reports in that window differ by at least
//!    [`ALT_STEP_MIN_FT`] at over [`ALT_RATE_FPM`] (the default bound of OA-CA-064);
//! 4. coast or extrapolation: the alert carried `AF_COAST` or `AF_UNCERTAIN` when it opened.
//!
//! What is not visible to the measurement is not guessed: a jump or altitude step that the tracker
//! saw and the recording did not, a report the tracker refused, and the identity of an aircraft
//! with two keys that the tracker never joined, are in `other` or in no cause.

use crate::scale_nuisance::{distance_m, Fix};
use std::collections::VecDeque;

const SECOND_NS: i64 = 1_000_000_000;
/// How far before an alert's start its aircraft's reports are looked at, ns.
pub const WINDOW_NS: i64 = 30 * SECOND_NS;
/// Under this apart, metres (0.1 NM), with the altitudes within [`ONE_AIRCRAFT_DZ_FT`], two keys are
/// taken as one aircraft.
pub const ONE_AIRCRAFT_H_M: f64 = 185.2;
/// The altitude difference, feet, that is a matching Mode C (its resolution is 100 ft).
pub const ONE_AIRCRAFT_DZ_FT: f64 = 100.0;
/// A displacement is a jump only if over this many metres (1 NM) and over [`JUMP_KT`].
pub const JUMP_MIN_M: f64 = 1852.0;
/// The ground speed, knots, over which a displacement between consecutive reports is a jump.
pub const JUMP_KT: f64 = 1000.0;
const MPS_PER_KT: f64 = 0.514_444_4;
/// An altitude step is an error only if at least this many feet and faster than [`ALT_RATE_FPM`].
pub const ALT_STEP_MIN_FT: i32 = 1000;
/// The rate, feet a minute, over which an altitude step between consecutive reports is an error.
pub const ALT_RATE_FPM: f64 = 10_000.0;

/// The causes, in the order they are taken; the last is the one no property fits.
pub const CAUSE_NAMES: [&str; 5] = [
    "one aircraft (same address, or under 0.1 NM and 100 ft apart at the first second)",
    "position jump (a displacement over 1 NM at over 1,000 kt between consecutive reports)",
    "altitude error (a step of 1,000 ft or more at over 10,000 ft/min between consecutive reports)",
    "coast or extrapolation (the track was coasting or uncertain when the alert opened)",
    "other (identity unconfirmed only, or no property above)",
];

/// What the recorded reports before an alert show of either aircraft.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Faults {
    pub jump: bool,
    pub alt_error: bool,
}

/// The faults of one aircraft's reports in the [`WINDOW_NS`] up to `start_ns`.
pub fn fix_faults(list: &VecDeque<Fix>, start_ns: i64) -> Faults {
    let mut faults = Faults::default();
    let mut previous: Option<&Fix> = None;
    for fix in list
        .iter()
        .filter(|f| f.time_ns <= start_ns && f.time_ns >= start_ns.saturating_sub(WINDOW_NS))
    {
        if let Some(before) = previous {
            let dt_s = (fix.time_ns - before.time_ns) as f64 / SECOND_NS as f64;
            let dist = distance_m(before, fix);
            if dist > JUMP_MIN_M && (dt_s <= 0.0 || dist > JUMP_KT * MPS_PER_KT * dt_s) {
                faults.jump = true;
            }
            if let (Some(a), Some(b)) = (before.alt_ft, fix.alt_ft) {
                let step = (b - a).abs();
                if step >= ALT_STEP_MIN_FT
                    && (dt_s <= 0.0 || f64::from(step) * 60.0 / dt_s > ALT_RATE_FPM)
                {
                    faults.alt_error = true;
                }
            }
        }
        previous = Some(fix);
    }
    faults
}

/// The faults of either of two aircraft.
pub fn pair_faults(a: Option<&VecDeque<Fix>>, b: Option<&VecDeque<Fix>>, start_ns: i64) -> Faults {
    let mut out = Faults::default();
    for list in [a, b].into_iter().flatten() {
        let f = fix_faults(list, start_ns);
        out.jump |= f.jump;
        out.alt_error |= f.alt_error;
    }
    out
}

/// The properties of a tracking-error alert, in the order of [`CAUSE_NAMES`] without `other`.
pub fn properties(
    same_address: bool,
    h_m: f64,
    dz_ft: f64,
    faults: Faults,
    coast: bool,
) -> [bool; 4] {
    let colocated = h_m < ONE_AIRCRAFT_H_M && dz_ft <= ONE_AIRCRAFT_DZ_FT;
    [
        same_address || colocated,
        faults.jump,
        faults.alt_error,
        coast,
    ]
}

/// The cause of an alert: the first property it has, else the last (`other`).
pub fn cause_of(props: &[bool; 4]) -> usize {
    props.iter().position(|p| *p).unwrap_or(props.len())
}

/// The table: for each cause, the tracking-error alerts (each in its first cause), those with the
/// property whatever else they have, and the open alerts per frame. `episodes` is the properties of
/// each alert of the run (`None` for one that is not a tracking error); `open` the episode index of
/// every alert open in each frame, frame after frame, `lens` the number of alerts of each frame.
pub fn table(episodes: &[Option<[bool; 4]>], open: &[u32], lens: &[u32]) -> String {
    let mut first = [0usize; 5];
    let mut with = [0usize; 4];
    let mut total = 0usize;
    for props in episodes.iter().flatten() {
        total += 1;
        if let Some(slot) = first.get_mut(cause_of(props)) {
            *slot += 1;
        }
        for (slot, p) in with.iter_mut().zip(props) {
            *slot += usize::from(*p);
        }
    }
    let (mut sum, mut most) = ([0u64; 5], [0u64; 5]);
    let (mut all_sum, mut all_most) = (0u64, 0u64);
    let mut at = 0usize;
    for len in lens {
        let end = at + *len as usize;
        let mut per = [0u64; 5];
        for index in open.get(at..end).unwrap_or(&[]) {
            if let Some(Some(props)) = episodes.get(*index as usize) {
                if let Some(slot) = per.get_mut(cause_of(props)) {
                    *slot += 1;
                }
            }
        }
        at = end;
        for ((s, m), p) in sum.iter_mut().zip(most.iter_mut()).zip(per) {
            *s += p;
            *m = (*m).max(p);
        }
        let n = u64::from(*len);
        all_sum += n;
        all_most = all_most.max(n);
    }
    let frames = lens.len().max(1) as f64;
    let all_mean = all_sum as f64 / frames;
    let share_of_open = |mean: f64| {
        if all_mean > 0.0 {
            mean * 100.0 / all_mean
        } else {
            0.0
        }
    };
    let mut out = String::from(
        "tracking-error alerts by cause (a measurement, not applied; each alert in the first cause it has)\n\
cause\talerts\tshare of tracking errors\twith the property\topen per frame mean\tshare of open alerts\tmost in a frame\n",
    );
    let with_column = with.iter().map(|n| n.to_string()).chain(["n/a".to_owned()]);
    for ((((name, count), property), total_open), top) in CAUSE_NAMES
        .iter()
        .zip(first)
        .zip(with_column)
        .zip(sum)
        .zip(most)
    {
        let mean = total_open as f64 / frames;
        out.push_str(&format!(
            "{name}\t{count}\t{}\t{property}\t{mean:.3}\t{:.2}%\t{top}\n",
            percent(count as f64, total as f64),
            share_of_open(mean),
        ));
    }
    let mean: f64 = sum.iter().sum::<u64>() as f64 / frames;
    out.push_str(&format!(
        "all tracking errors\t{total}\t100.00%\t\t{mean:.3}\t{:.2}%\t\n",
        if all_mean > 0.0 {
            mean * 100.0 / all_mean
        } else {
            0.0
        }
    ));
    out.push_str(&format!(
        "all open alerts\t\t\t\t{all_mean:.3}\t100.00%\t{all_most}\n"
    ));
    out
}

fn percent(part: f64, whole: f64) -> String {
    if whole <= 0.0 {
        "n/a".to_owned()
    } else {
        format!("{:.2}%", part * 100.0 / whole)
    }
}
