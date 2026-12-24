//! The spells in which each alert of a run was shown, and what a second run of the same input did to
//! them (OA-REG-084): an alert can leave the list and come back, which is one alert and two spells,
//! and each return sounds again. Shell (B1, B3, B7). A measurement; it gates nothing.

use crate::scale_alert_load::sounds;
use crate::surveillance::SurveillanceFrame;
use std::collections::BTreeMap;

const NETS: [&str; 2] = ["conflict alert", "terrain warning"];

/// The net (an index of [`NETS`]) and the aircraft; the second is 0 for a terrain warning.
type Key = (usize, u32, u32);

/// One spell: the seconds from which and to which the alert was shown, the last one not included, and
/// whether it sounded in any. A terrain warning always sounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Spell {
    from_s: i64,
    to_s: i64,
    sounded: bool,
}

/// Every spell of a run, in time order for each alert.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Spells(BTreeMap<Key, Vec<Spell>>);

impl Spells {
    /// Takes the frame of second `at_s`; the frames are a second apart.
    pub fn frame(&mut self, at_s: i64, frame: &SurveillanceFrame) {
        for alert in &frame.ca_open {
            let key = (0, alert.addr_a, alert.addr_b);
            self.shown(key, at_s, || sounds(alert, &frame.tracks));
        }
        for alert in frame.msaw.iter().flat_map(|m| &m.open) {
            self.shown((1, alert.addr, 0), at_s, || true);
        }
    }

    fn shown(&mut self, key: Key, at_s: i64, sounds: impl Fn() -> bool) {
        let spells = self.0.entry(key).or_default();
        if spells.last().is_none_or(|last| last.to_s != at_s) {
            spells.push(Spell {
                from_s: at_s,
                to_s: at_s,
                sounded: false,
            });
        }
        if let Some(last) = spells.last_mut() {
            last.to_s = at_s + 1;
            last.sounded = last.sounded || sounds();
        }
    }

    /// One line a spell: net, the two addresses in hex, from, to and whether it sounded.
    pub fn text(&self) -> String {
        let mut out = String::new();
        for ((net, a, b), spells) in &self.0 {
            for s in spells {
                let sounded = u8::from(s.sounded);
                let line = format!("{net} {a:x} {b:x} {} {} {sounded}\n", s.from_s, s.to_s);
                out.push_str(&line);
            }
        }
        out
    }

    /// Reads what [`Self::text`] wrote.
    pub fn parse(text: &str) -> Result<Self, String> {
        let mut out = Self::default();
        for line in text.lines() {
            let (key, spell) = parse_line(line).ok_or_else(|| format!("spell: {line}"))?;
            out.0.entry(key).or_default().push(spell);
        }
        Ok(out)
    }
}

fn parse_line(line: &str) -> Option<(Key, Spell)> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let [net, a, b, from_s, to_s, sounded] = words[..] else {
        return None;
    };
    let net = net.parse().ok().filter(|net| *net < NETS.len())?;
    let address = |text| u32::from_str_radix(text, 16).ok();
    let spell = Spell {
        from_s: from_s.parse().ok()?,
        to_s: to_s.parse().ok()?,
        sounded: sounded == "1",
    };
    Some(((net, address(a)?, address(b)?), spell))
}

/// What run `after` did to the spells of run `before`, for each net. A spell is lost when `after`
/// shows its alert in no second of it, and later by the seconds until it does; one of `after` is new
/// when `before` shows its alert in no second of it. The last five columns are the seconds of `before`
/// that `after` does not show (see [`Unshown`]).
pub fn compare(before: &Spells, after: &Spells) -> String {
    let mut out = String::from(
        "net\trun\talerted\tspells\tsound starts\tshown s\tlost\tlater\tlater most s\tsooner\tnew\t\
         not shown s\tin spells\tlongest s\tshown again\tsounding\n",
    );
    for (net, name) in NETS.iter().enumerate() {
        for (run, this, other) in [("before", before, None), ("after", after, Some(before))] {
            let of_net = this.0.iter().filter(|((n, _, _), _)| *n == net);
            let all: Vec<&Spell> = of_net.clone().flat_map(|(_, spells)| spells).collect();
            out.push_str(&format!(
                "{name}\t{run}\t{}\t{}\t{}\t{}",
                of_net.count(),
                all.len(),
                all.iter().filter(|s| s.sounded).count(),
                all.iter().map(|s| s.to_s - s.from_s).sum::<i64>()
            ));
            if let Some(before) = other {
                let late = delays(before, after, net);
                let later = late.iter().flatten().filter(|d| **d > 0);
                let early = delays(after, before, net);
                out.push_str(&format!(
                    "\t{}\t{}\t{}\t{}\t{}",
                    late.iter().filter(|d| d.is_none()).count(),
                    later.clone().count(),
                    later.max().unwrap_or(&0),
                    early.iter().flatten().filter(|d| **d > 0).count(),
                    early.iter().filter(|d| d.is_none()).count()
                ));
                let u = unshown(before, after, net);
                out.push_str(&format!(
                    "\t{}\t{}\t{}\t{}\t{}",
                    u.seconds, u.spells, u.longest_s, u.again, u.again_sounding
                ));
            }
            out.push('\n');
        }
    }
    out
}

/// For each spell of `of`, how long after its start `other` first shows the same alert within it; none
/// when it does not.
fn delays(of: &Spells, other: &Spells, net: usize) -> Vec<Option<i64>> {
    let mut out = Vec::new();
    for (key, spells) in of.0.iter().filter(|((n, _, _), _)| *n == net) {
        let there = other.0.get(key).map_or(&[][..], Vec::as_slice);
        out.extend(spells.iter().map(|s| {
            let first = there
                .iter()
                .find(|o| o.to_s > s.from_s && o.from_s < s.to_s);
            first.map(|o| (o.from_s - s.from_s).max(0))
        }));
    }
    out
}

/// The seconds of a run's spells that another run does not show.
#[derive(Debug, Default)]
struct Unshown {
    seconds: i64,
    /// The spells with such a second, and the longest stretch of them in one.
    spells: usize,
    longest_s: i64,
    /// Stretches inside a spell after which the other run shows the alert again, and those of them
    /// whose return sounds.
    again: usize,
    again_sounding: usize,
}

fn unshown(of: &Spells, other: &Spells, net: usize) -> Unshown {
    let mut out = Unshown::default();
    for (key, spells) in of.0.iter().filter(|((n, _, _), _)| *n == net) {
        let there = other.0.get(key).map_or(&[][..], Vec::as_slice);
        for s in spells {
            let before = out.seconds;
            let mut shown_to = s.from_s;
            for o in there {
                if o.to_s <= s.from_s || o.from_s >= s.to_s {
                    continue;
                }
                let gap = (o.from_s - shown_to).max(0);
                if gap > 0 && shown_to > s.from_s {
                    out.again += 1;
                    out.again_sounding += usize::from(o.sounded);
                }
                out.seconds += gap;
                out.longest_s = out.longest_s.max(gap);
                shown_to = shown_to.max(o.to_s);
            }
            let end = (s.to_s - shown_to).max(0);
            out.seconds += end;
            out.longest_s = out.longest_s.max(end);
            out.spells += usize::from(out.seconds > before);
        }
    }
    out
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    // Derivation: of three spells the second run shows the first from 2 s on, the second not at all and
    // the third from 3 s before it; it adds one of another pair. 10 + 5 + 10 s are shown against 8 + 13 + 1.
    // REQ: OA-REG-084
    #[test]
    fn a_comparison_counts_the_spells_lost_later_sooner_and_new() {
        let before = "0 a b 10 20 1\n0 a b 30 35 1\n0 a c 50 60 0\n";
        let after = "0 a b 12 20 1\n0 a c 47 60 1\n0 a d 5 6 0\n";
        let [before, after] = [before, after].map(|text| {
            let spells = Spells::parse(text).unwrap();
            assert_eq!(spells.text(), text);
            spells
        });
        let table = compare(&before, &after);
        let rows: Vec<&str> = table.lines().collect();
        assert_eq!(rows[1], "conflict alert\tbefore\t2\t3\t2\t25");
        assert_eq!(
            rows[2],
            "conflict alert\tafter\t3\t3\t2\t22\t1\t1\t2\t1\t1\t7\t2\t5\t0\t0"
        );
        assert_eq!(
            rows[4],
            "terrain warning\tafter\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0\t0"
        );
        for bad in ["2 a b 1 2 1", "0 a b 1 2", "0 x b 1 2 1"] {
            assert!(Spells::parse(bad).is_err(), "{bad}");
        }
    }

    // Derivation: the second run shows 10 to 14 and 16 to 18 of the first spell's 10 to 20, so 2 s are
    // missing before it returns, sounding, and 2 s at the end; and all of the second spell but 1 s at 34,
    // before a silent return.
    // REQ: OA-REG-084
    #[test]
    fn a_comparison_counts_the_seconds_missing_inside_a_spell_and_at_its_end() {
        let before = Spells::parse("0 a b 10 20 1\n0 a b 30 40 1\n").unwrap();
        let after = "0 a b 10 14 1\n0 a b 16 18 1\n0 a b 30 34 1\n0 a b 35 41 0\n";
        let u = unshown(&before, &Spells::parse(after).unwrap(), 0);
        let counts = (u.seconds, u.spells, u.longest_s, u.again, u.again_sounding);
        assert_eq!(counts, (5, 2, 2, 2, 1));
    }

    // A spell goes on while its alert is shown in the next second and ends when it is not; it sounded
    // when any of its seconds did.
    // REQ: OA-REG-084
    #[test]
    fn an_alert_shown_again_after_a_second_away_begins_a_new_spell() {
        let mut spells = Spells::default();
        for (at_s, sounds) in [(1, false), (2, true), (4, false)] {
            spells.shown((0, 10, 11), at_s, || sounds);
        }
        assert_eq!(spells.text(), "0 a b 1 3 1\n0 a b 4 5 0\n");
    }
}
