//! Two records of the same days, compared second by second (row w2-67, docs/design/FRESH_DAY.md,
//! "The continuous session against the bounded one"). Shell (B1, B3).
//!
//! The records are the folders `regional-scale-load --whole-nas --grade-files --record` writes: the
//! hourly `tracks-HHHH.bin.gz` (a block of a 16-byte header and 28 bytes a live track for every
//! update, as `oa_regional_session::whole_nas_record` has it) and `alerts.tsv`. The tool does not
//! read the 28 bytes as numbers: a second is identical when its block is the same bytes, and a
//! block that is not is described track by track (addresses in one only, the fields that differ).
//! The alerts are compared as the set of episodes open at each second, and the episodes that began
//! and ended inside the compared seconds are compared field by field.
//!
//! The first record is the shorter session (the bounded one, a day alone) and the second the
//! longer (the continuous one); only the first `seconds` updates of each are read.

use crate::stdds_extract::GzRead;
use oa_sha256::Sha256;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::Read;
use std::path::{Path, PathBuf};

/// Bytes of an update's header: update number u32, time i64 (Unix ns), track count u32.
pub const HEADER_LEN: usize = 16;
/// Bytes of a track in a block.
pub const RECORD_LEN: usize = 28;
/// The names of the fields of a track record, in order, with their byte ranges.
const FIELDS: [(&str, usize, usize); 8] = [
    ("address", 0, 4),
    ("latitude", 4, 8),
    ("longitude", 8, 12),
    ("altitude", 12, 16),
    ("east velocity", 16, 20),
    ("north velocity", 20, 24),
    ("flags", 24, 26),
    ("padding", 26, 28),
];
/// Differences listed in full; the rest are counted.
const LISTED: usize = 10;
/// Tracks named in the description of one second.
const NAMED: usize = 3;

/// One update of a track file, as the bytes it holds.
pub struct Block {
    pub number: u32,
    pub time_ns: i64,
    pub count: u32,
    /// The header and the records.
    pub raw: Vec<u8>,
}

/// The updates of a record folder in order.
pub struct Blocks {
    files: std::vec::IntoIter<PathBuf>,
    hour: Vec<u8>,
    at: usize,
}

fn le<const N: usize>(raw: &[u8], at: usize) -> Option<[u8; N]> {
    raw.get(at..at.checked_add(N)?)?.try_into().ok()
}

/// Opens the track files of the record folder `dir`, by hour.
pub fn read_blocks(dir: &Path) -> Result<Blocks, String> {
    let walk = oa_sealed::walk_unsealed(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut files: Vec<PathBuf> = walk
        .files
        .into_iter()
        .filter(|p| p.parent() == Some(dir))
        .filter(|p| {
            p.file_name().is_some_and(|n| {
                n.to_string_lossy().starts_with("tracks-")
                    && n.to_string_lossy().ends_with(".bin.gz")
            })
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("{}: no tracks-*.bin.gz", dir.display()));
    }
    Ok(Blocks {
        files: files.into_iter(),
        hour: Vec::new(),
        at: 0,
    })
}

impl Iterator for Blocks {
    type Item = Result<Block, String>;

    fn next(&mut self) -> Option<Self::Item> {
        while self.at >= self.hour.len() {
            let path = self.files.next()?;
            let file = match oa_sealed::open(&path) {
                Ok(f) => f,
                Err(e) => return Some(Err(format!("{}: {e}", path.display()))),
            };
            let mut gz = GzRead::new(file);
            self.hour.clear();
            self.at = 0;
            if let Err(e) = gz.read_to_end(&mut self.hour) {
                return Some(Err(format!("{}: {e}", path.display())));
            }
            if gz.cut().is_some() {
                return Some(Err(format!("{}: the stream is cut off", path.display())));
            }
        }
        let head = (
            le::<4>(&self.hour, self.at),
            le::<8>(&self.hour, self.at + 4),
            le::<4>(&self.hour, self.at + 12),
        );
        let (Some(number), Some(time), Some(count)) = head else {
            return Some(Err("a track file ends inside an update's header".into()));
        };
        let count = u32::from_le_bytes(count);
        let len = HEADER_LEN + RECORD_LEN * count as usize;
        let Some(raw) = self.hour.get(self.at..self.at + len) else {
            return Some(Err(format!(
                "a track file ends inside update {}",
                u32::from_le_bytes(number)
            )));
        };
        let block = Block {
            number: u32::from_le_bytes(number),
            time_ns: i64::from_le_bytes(time),
            count,
            raw: raw.to_vec(),
        };
        self.at += len;
        Some(Ok(block))
    }
}

/// What differs between two updates that are not the same bytes, in words.
pub fn describe_block(a: &Block, b: &Block) -> String {
    if a.number != b.number || a.time_ns != b.time_ns {
        return format!(
            "header: update {} at {} ns against update {} at {} ns",
            a.number, a.time_ns, b.number, b.time_ns
        );
    }
    let tracks = |blk: &Block| -> BTreeMap<u32, Vec<u8>> {
        blk.raw
            .get(HEADER_LEN..)
            .unwrap_or(&[])
            .chunks_exact(RECORD_LEN)
            .map(|r| {
                let addr = le::<4>(r, 0).map_or(0, u32::from_le_bytes);
                (addr, r.to_vec())
            })
            .collect()
    };
    let (ta, tb) = (tracks(a), tracks(b));
    let only = |x: &BTreeMap<u32, Vec<u8>>, y: &BTreeMap<u32, Vec<u8>>| -> Vec<String> {
        x.keys()
            .filter(|k| !y.contains_key(k))
            .map(|k| format!("{k:06X}"))
            .collect()
    };
    let (only_a, only_b) = (only(&ta, &tb), only(&tb, &ta));
    let mut parts = Vec::new();
    if a.count != b.count {
        parts.push(format!("track count {} against {}", a.count, b.count));
    }
    let named = |v: &[String]| v.iter().take(NAMED).cloned().collect::<Vec<_>>().join(",");
    if !only_a.is_empty() {
        parts.push(format!(
            "{} track(s) only in the first ({})",
            only_a.len(),
            named(&only_a)
        ));
    }
    if !only_b.is_empty() {
        parts.push(format!(
            "{} track(s) only in the second ({})",
            only_b.len(),
            named(&only_b)
        ));
    }
    let mut changed = 0usize;
    for (addr, ra) in &ta {
        let Some(rb) = tb.get(addr) else { continue };
        if ra == rb {
            continue;
        }
        changed += 1;
        if changed <= NAMED {
            let names: Vec<&str> = FIELDS
                .iter()
                .filter(|(_, from, to)| ra.get(*from..*to) != rb.get(*from..*to))
                .map(|(n, _, _)| *n)
                .collect();
            parts.push(format!("track {addr:06X} differs in {}", names.join(", ")));
        }
    }
    if changed > NAMED {
        parts.push(format!("{} track(s) differ in all", changed));
    }
    if parts.is_empty() {
        parts.push("the same tracks and fields in a different order".into());
    }
    parts.join("; ")
}

/// One conflict-alert episode of `alerts.tsv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Episode {
    pub open: bool,
    /// The state is `held`: the session still held the episode at the end of its run, its conflict lapsed.
    pub held: bool,
    pub addr_a: u64,
    pub addr_b: u64,
    pub start_ns: i64,
    pub end_ns: i64,
    /// The tab-separated fields after the state, as written.
    pub fields: Vec<String>,
}

/// The episodes of an `alerts.tsv` text and its field names after the state.
pub fn parse_alerts(text: &str) -> Result<(Vec<String>, Vec<Episode>), String> {
    let mut lines = text.lines();
    let names: Vec<String> = lines
        .next()
        .ok_or("alerts.tsv is empty")?
        .split('\t')
        .skip(1)
        .map(str::to_string)
        .collect();
    let mut out = Vec::new();
    for (n, line) in lines.enumerate() {
        let cols: Vec<&str> = line.split('\t').collect();
        let bad = || format!("alerts.tsv line {}: not an episode", n + 2);
        if cols.len() != names.len() + 1 {
            return Err(bad());
        }
        let num = |i: usize| cols.get(i).and_then(|c| c.parse::<i64>().ok());
        let (Some(a), Some(b), Some(start), Some(end)) = (num(1), num(2), num(3), num(4)) else {
            return Err(bad());
        };
        out.push(Episode {
            open: cols.first() != Some(&"closed"),
            held: cols.first() == Some(&"held"),
            addr_a: a as u64,
            addr_b: b as u64,
            start_ns: start,
            end_ns: end,
            fields: cols.iter().skip(1).map(|c| (*c).to_string()).collect(),
        });
    }
    Ok((names, out))
}

/// The result of a comparison.
#[derive(Debug, Default)]
pub struct Comparison {
    /// Updates compared.
    pub seconds: u32,
    /// Updates whose tracks are the same bytes in both.
    pub tracks_identical: u32,
    /// Updates at which the open alert episodes are the same in both.
    pub alerts_identical: u32,
    /// Updates identical in both the tracks and the alerts.
    pub identical: u32,
    /// The first differences: the update, the time in ns and what differs.
    pub differences: Vec<(u32, i64, String)>,
    /// The first updates whose tracks differ, the same way.
    pub track_differences: Vec<(u32, i64, String)>,
    /// The first update at which the alerts differ, and the time of the last one.
    pub alert_span: Option<(u32, u32)>,
    /// Episodes in the second record only, that began inside the seconds: over inside them, and not.
    pub only_second: (usize, usize),
    /// Of the episodes only in the second that were over by the last second, the longest time in
    /// seconds one was over before it.
    pub only_second_over_s: i64,
    /// Of the episodes carried, those the first record holds in state `held`, all matched on what
    /// their end time fixes.
    pub held: usize,
    /// Episodes in the first record only.
    pub only_first: usize,
    /// Episodes in both whose fields differ.
    pub fields_differ: usize,
    /// The chain of the SHA-256 of every update's block, in each record, as hex.
    pub tracks_chain: [String; 2],
    /// The chain of the SHA-256 of every update's open episodes, in each record, as hex.
    pub alerts_chain: [String; 2],
    /// Episodes of each record that began inside the seconds compared.
    pub episodes: [usize; 2],
    /// Of those, the episodes that began and ended inside them in both records, compared in every field.
    pub episodes_whole: usize,
    /// Of those, the episodes still open at the last second compared in at least one record.
    pub episodes_carried: usize,
}

fn hex_of(d: &[u8; 32]) -> String {
    oa_sha256::to_hex(d)
}

fn chain(prev: &[u8; 32], item: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    let _ = h.update(prev);
    let _ = h.update(item);
    h.finalize()
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    let _ = h.update(bytes);
    h.finalize()
}

/// The index range of `times` an episode of `[start, end]` covers, clipped to the times; `None` for none.
fn span(times: &[i64], start: i64, end: Option<i64>) -> Option<(usize, usize)> {
    let lo = times.partition_point(|t| *t < start);
    let hi = match end {
        Some(e) => times.partition_point(|t| *t <= e),
        None => times.len(),
    };
    (lo < hi).then_some((lo, hi - 1))
}

type Key = (u64, u64, i64);

fn by_key(episodes: &[Episode], last_ns: i64) -> BTreeMap<Key, &Episode> {
    episodes
        .iter()
        .filter(|e| e.start_ns <= last_ns)
        .map(|e| ((e.addr_a, e.addr_b, e.start_ns), e))
        .collect()
}

/// The seconds at which the open episodes differ, with the first cause of each, and the counts of
/// the episodes compared.
struct AlertDiff {
    seconds: BTreeMap<usize, String>,
    whole: usize,
    carried: usize,
    counts: [usize; 2],
    only_second: (usize, usize),
    only_second_over_s: i64,
    only_first: usize,
    fields_differ: usize,
    held: usize,
}

fn compare_episodes(
    names: &[String],
    times: &[i64],
    a: &[Episode],
    b: &[Episode],
) -> Result<AlertDiff, String> {
    let last = *times.last().ok_or("no seconds to compare")?;
    let (ka, kb) = (by_key(a, last), by_key(b, last));
    let mut out = AlertDiff {
        seconds: BTreeMap::new(),
        whole: 0,
        carried: 0,
        counts: [ka.len(), kb.len()],
        only_second: (0, 0),
        only_second_over_s: 0,
        only_first: 0,
        fields_differ: 0,
        held: 0,
    };
    let keys: BTreeSet<&Key> = ka.keys().chain(kb.keys()).collect();
    for key in keys {
        let end_of = |e: Option<&&Episode>| e.filter(|e| !e.open || e.held).map(|e| e.end_ns);
        let (ea, eb) = (ka.get(key), kb.get(key));
        let sa = ea.and_then(|e| span(times, e.start_ns, end_of(Some(e))));
        let mut sb = eb.and_then(|e| span(times, e.start_ns, end_of(Some(e))));
        // An episode held at the end of the first record is compared as of its last conflict: the
        // second may go on, the conflict having resumed.
        if let (Some(x), Some(a), Some(b)) = (ea, sa, sb) {
            if x.held {
                sb = Some((b.0, b.1.min(a.1)));
            }
        }
        let label = format!("episode {}-{} from {} ns", key.0, key.1, key.2);
        match (ea, eb) {
            (Some(_), None) => out.only_first += 1,
            (None, Some(y)) if !y.open && y.end_ns <= last => {
                out.only_second.0 += 1;
                out.only_second_over_s = out
                    .only_second_over_s
                    .max((last - y.end_ns) / 1_000_000_000);
            }
            (None, Some(_)) => out.only_second.1 += 1,
            _ => {}
        }
        if sa != sb {
            let (lo, hi) = (
                sa.map_or(usize::MAX, |s| s.0)
                    .min(sb.map_or(usize::MAX, |s| s.0)),
                sa.map_or(0, |s| s.1).max(sb.map_or(0, |s| s.1)),
            );
            let inside =
                |s: Option<(usize, usize)>, i: usize| s.is_some_and(|s| s.0 <= i && i <= s.1);
            for i in lo..=hi {
                if inside(sa, i) != inside(sb, i) {
                    let why = match (ea, eb) {
                        (Some(_), None) => format!("{label} is in the first only"),
                        (None, Some(_)) => format!("{label} is in the second only"),
                        _ => format!("{label} is open {sa:?} against {sb:?} (indexes)"),
                    };
                    out.seconds.entry(i).or_insert(why);
                }
            }
            continue;
        }
        let (Some(x), Some(y)) = (ea, eb) else {
            continue;
        };
        if x.open {
            // Open or held at the end of the first record: what its end time fixes must match.
            out.carried += 1;
            out.held += usize::from(x.held);
            if let Some(why) = ended_difference(names, x, y) {
                out.fields_differ += 1;
                let at = sa.map_or(0, |s| s.0);
                out.seconds.entry(at).or_insert(format!("{label}: {why}"));
            }
            continue;
        }
        if y.open || x.end_ns > last || y.end_ns > last {
            out.carried += 1;
            continue;
        }
        out.whole += 1;
        if x.fields != y.fields {
            out.fields_differ += 1;
            let field = x
                .fields
                .iter()
                .zip(&y.fields)
                .position(|(p, q)| p != q)
                .and_then(|i| names.get(i))
                .map_or("a field", String::as_str);
            let at = sa.map_or(0, |s| s.0);
            out.seconds
                .entry(at)
                .or_insert(format!("{label} differs in {field}"));
        }
    }
    Ok(out)
}

/// What differs, for an episode the first record still had open or held at its end, from the same
/// episode in the second (which may have gone on): start and addresses are the key; the time to
/// loss at the first cycle is fixed; the second's last conflict is not earlier; the smallest
/// misses are not larger; and when the peak is the same cycle, the fields of the peak are the same.
fn ended_difference(names: &[String], x: &Episode, y: &Episode) -> Option<String> {
    let at = |e: &Episode, n: &str| {
        names
            .iter()
            .position(|m| m == n)
            .and_then(|i| e.fields.get(i))
            .cloned()
            .unwrap_or_default()
    };
    let num = |e: &Episode, n: &str| at(e, n).parse::<f64>().ok().filter(|v| v.is_finite());
    if y.end_ns < x.end_ns {
        return Some(format!(
            "ends {} ns, before the first's {} ns",
            y.end_ns, x.end_ns
        ));
    }
    let same = |n: &str| at(x, n) == at(y, n);
    let mut fixed = vec!["ttl_first_s"];
    if y.end_ns == x.end_ns {
        fixed.extend(names.iter().map(String::as_str));
    } else if same("peak_ns") {
        fixed.extend(["peak_ns", "ttl_peak_s", "h_now_peak_m", "lat_e7", "lon_e7"]);
    }
    if let Some(n) = fixed.into_iter().find(|n| !same(n)) {
        return Some(format!("differs in {n}"));
    }
    for n in ["min_h_miss_m", "min_v_miss_ft"] {
        if let (Some(p), Some(q)) = (num(x, n), num(y, n)) {
            if q > p {
                return Some(format!("{n} is larger in the second"));
            }
        }
    }
    None
}

/// The open episodes at one second of `times`, as the bytes that are chained: the keys, in order.
fn open_keys(episodes: &BTreeMap<Key, &Episode>, times: &[i64]) -> HashMap<usize, Vec<Key>> {
    let mut at: HashMap<usize, Vec<Key>> = HashMap::new();
    for (key, e) in episodes {
        let end = (!e.open || e.held).then_some(e.end_ns);
        if let Some((lo, hi)) = span(times, e.start_ns, end) {
            for i in lo..=hi {
                at.entry(i).or_default().push(*key);
            }
        }
    }
    at
}

fn keys_bytes(keys: &[Key]) -> Vec<u8> {
    let mut v = Vec::new();
    for (a, b, s) in keys {
        v.extend_from_slice(&a.to_le_bytes());
        v.extend_from_slice(&b.to_le_bytes());
        v.extend_from_slice(&s.to_le_bytes());
    }
    v
}

fn read_text(path: &Path) -> Result<String, String> {
    let mut f = oa_sealed::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut text = String::new();
    f.read_to_string(&mut text)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(text)
}

/// Compares the first `seconds` updates (all of the first record's when `None`) of the records in `a` and `b`.
pub fn compare(a: &Path, b: &Path, seconds: Option<u32>) -> Result<Comparison, String> {
    let (mut ia, mut ib) = (read_blocks(a)?, read_blocks(b)?);
    let mut out = Comparison::default();
    let mut times: Vec<i64> = Vec::new();
    let mut bad_tracks: BTreeMap<usize, String> = BTreeMap::new();
    let (mut ca, mut cb) = ([0u8; 32], [0u8; 32]);
    loop {
        if seconds.is_some_and(|n| out.seconds >= n) {
            break;
        }
        let Some(x) = ia.next() else { break };
        let x = x?;
        let Some(y) = ib.next() else {
            return Err(format!(
                "the second record ends at update {}, before the first",
                out.seconds
            ));
        };
        let y = y?;
        ca = chain(&ca, &sha(&x.raw));
        cb = chain(&cb, &sha(&y.raw));
        if x.raw == y.raw {
            out.tracks_identical += 1;
        } else {
            bad_tracks.insert(times.len(), describe_block(&x, &y));
        }
        times.push(x.time_ns);
        out.seconds += 1;
    }
    if let Some(n) = seconds {
        if out.seconds < n {
            return Err(format!(
                "the first record holds {} updates, not {n}",
                out.seconds
            ));
        }
    }
    out.tracks_chain = [hex_of(&ca), hex_of(&cb)];
    let (names, ea) = parse_alerts(&read_text(&a.join("alerts.tsv"))?)?;
    let (_, eb) = parse_alerts(&read_text(&b.join("alerts.tsv"))?)?;
    let diff = compare_episodes(&names, &times, &ea, &eb)?;
    let last = times.last().copied().unwrap_or(0);
    let (ma, mb) = (by_key(&ea, last), by_key(&eb, last));
    let (oa, ob) = (open_keys(&ma, &times), open_keys(&mb, &times));
    let (mut ha, mut hb) = ([0u8; 32], [0u8; 32]);
    for i in 0..times.len() {
        let none = Vec::new();
        ha = chain(&ha, &keys_bytes(oa.get(&i).unwrap_or(&none)));
        hb = chain(&hb, &keys_bytes(ob.get(&i).unwrap_or(&none)));
    }
    out.alerts_chain = [hex_of(&ha), hex_of(&hb)];
    out.episodes = diff.counts;
    out.episodes_whole = diff.whole;
    out.episodes_carried = diff.carried;
    out.only_second = diff.only_second;
    out.only_second_over_s = diff.only_second_over_s;
    out.only_first = diff.only_first;
    out.held = diff.held;
    out.fields_differ = diff.fields_differ;
    out.alert_span = diff
        .seconds
        .keys()
        .next()
        .zip(diff.seconds.keys().next_back())
        .map(|(f, l)| (*f as u32, *l as u32));
    for (i, why) in bad_tracks.iter().take(LISTED) {
        out.track_differences
            .push((*i as u32, times.get(*i).copied().unwrap_or(0), why.clone()));
    }
    let mut seconds_bad: BTreeSet<usize> = bad_tracks.keys().copied().collect();
    seconds_bad.extend(diff.seconds.keys().copied());
    let alerts_bad = diff.seconds.len();
    out.alerts_identical = out.seconds - alerts_bad as u32;
    out.identical = out.seconds - seconds_bad.len() as u32;
    for i in seconds_bad.iter().take(LISTED) {
        let mut why = Vec::new();
        if let Some(t) = bad_tracks.get(i) {
            why.push(format!("tracks: {t}"));
        }
        if let Some(t) = diff.seconds.get(i) {
            why.push(format!("alerts: {t}"));
        }
        out.differences.push((
            *i as u32,
            times.get(*i).copied().unwrap_or(0),
            why.join("; "),
        ));
    }
    Ok(out)
}

/// The text of a comparison.
pub fn report(c: &Comparison, name_a: &str, name_b: &str) -> String {
    let mut s = format!(
        "seconds compared\t{}\nseconds identical (tracks and alerts)\t{}\n  tracks identical\t{}\n  alerts identical\t{}\n",
        c.seconds, c.identical, c.tracks_identical, c.alerts_identical
    );
    s.push_str(&format!(
        "alert episodes begun in the seconds\t{}: {name_a}, {}: {name_b}\n  over in both, every field compared\t{}\n  still open at the last second, start, addresses and what the end time fixes compared\t{} ({} of them held)\n",
        c.episodes[0], c.episodes[1], c.episodes_whole, c.episodes_carried, c.held
    ));
    for (n, name) in [name_a, name_b].iter().enumerate() {
        let (t, a) = (c.tracks_chain.get(n), c.alerts_chain.get(n));
        s.push_str(&format!(
            "{name}: tracks chain {}, alerts chain {}\n",
            t.map_or("", String::as_str),
            a.map_or("", String::as_str)
        ));
    }
    let different = c.seconds - c.identical;
    if different == 0 {
        s.push_str("result\tIDENTICAL\n");
    } else {
        s.push_str(&format!("result\t{different} second(s) DIFFER\n"));
        s.push_str(&format!(
            "episodes only in {name_a}\t{}\nepisodes only in {name_b}\t{} over inside the seconds (the longest over {} s before the last second), {} not\nepisodes in both with a field that differs\t{}\n",
            c.only_first, c.only_second.0, c.only_second_over_s, c.only_second.1, c.fields_differ
        ));
        if let Some((f, l)) = c.alert_span {
            s.push_str(&format!("alerts differ from second {f} to second {l}\n"));
        }
        for (label, list) in [("tracks", &c.track_differences), ("first", &c.differences)] {
            for (i, t, why) in list {
                s.push_str(&format!("{label} second {i} ({t} ns)\t{why}\n"));
            }
        }
    }
    s
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use oa_deflate::GzipWriter;
    use std::io::Write;

    const T0: i64 = 1_796_688_000_000_000_000;
    const HEADER: &str = "state\taddr_a\taddr_b\tstart_ns\tend_ns\tpeak_ns\tmin_h_miss_m\n";

    fn temp(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("oa-compare-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn track(addr: u32, lat: i32) -> Vec<u8> {
        let mut r = Vec::new();
        for v in [addr as i32, lat, -800_000_000, 35_000, 100, 200] {
            r.extend_from_slice(&v.to_le_bytes());
        }
        r.extend_from_slice(&3u16.to_le_bytes());
        r.extend_from_slice(&[0, 0]);
        r
    }

    fn block(n: u32, tracks: &[Vec<u8>]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&n.to_le_bytes());
        b.extend_from_slice(&(T0 + i64::from(n) * 1_000_000_000).to_le_bytes());
        b.extend_from_slice(&(tracks.len() as u32).to_le_bytes());
        for t in tracks {
            b.extend_from_slice(t);
        }
        b
    }

    /// A record of `n` seconds in two hourly files (the split after second 4); `edit` may change a second's tracks.
    fn record(dir: &Path, n: u32, alerts: &str, edit: &dyn Fn(u32, &mut Vec<Vec<u8>>)) {
        let mut hours = [Vec::new(), Vec::new()];
        for s in 0..n {
            let mut tracks = vec![
                track(0xA1, 300_000_000 + s as i32),
                track(0xB2, 310_000_000),
            ];
            edit(s, &mut tracks);
            hours[usize::from(s >= 5)].extend(block(s, &tracks));
        }
        for (h, raw) in hours.iter().enumerate() {
            if raw.is_empty() {
                continue;
            }
            let mut gz = GzipWriter::new(6);
            let mut file =
                std::fs::File::create(dir.join(format!("tracks-{h:04}.bin.gz"))).unwrap();
            gz.write(raw, &mut |b| file.write_all(b)).unwrap();
            gz.finish(&mut |b| file.write_all(b)).unwrap();
        }
        std::fs::write(dir.join("alerts.tsv"), format!("{HEADER}{alerts}")).unwrap();
    }

    fn ep(state: &str, start_s: i64, end_s: i64, miss: &str) -> String {
        let t = |s: i64| T0 + s * 1_000_000_000;
        format!(
            "{state}\t1\t2\t{}\t{}\t{}\t{miss}\n",
            t(start_s),
            t(end_s),
            t(start_s + 1)
        )
    }

    // Derivation: two records of ten seconds built from the same tracks and the same closed episode
    // are the same bytes at every second, so ten seconds are compared and ten are identical; the
    // second record goes on for four seconds more, which are not read. An episode open at the end of
    // the first record and still open in the second is carried, not compared in every field.
    // REQ: OA-REG-097
    #[test]
    fn two_records_of_the_same_seconds_are_identical() {
        let (a, b) = (temp("same-a"), temp("same-b"));
        let alerts = format!("{}{}", ep("closed", 2, 4, "90"), ep("open", 8, 9, "50"));
        record(&a, 10, &alerts, &|_, _| {});
        record(
            &b,
            14,
            &format!("{}{}", ep("closed", 2, 4, "90"), ep("closed", 8, 12, "40")),
            &|_, _| {},
        );
        let c = compare(&a, &b, None).unwrap();
        assert_eq!(
            (c.seconds, c.identical, c.tracks_identical),
            (10, 10, 10),
            "{c:?}"
        );
        assert_eq!(c.tracks_chain[0], c.tracks_chain[1]);
        assert_eq!(c.alerts_chain[0], c.alerts_chain[1]);
        assert_eq!((c.episodes_whole, c.episodes_carried), (1, 1));
        assert!(report(&c, "bounded", "continuous").contains("result\tIDENTICAL"));
    }

    // Derivation: the second record has track B2 moved north at second 7 only. Seconds 0 to 6 and 8 and
    // 9 are identical, so 9 of 10 are, and the first difference is second 7, naming the track and the
    // field (latitude); the chains of the two records differ.
    // REQ: OA-REG-097
    #[test]
    fn a_changed_track_is_named_at_its_first_second() {
        let (a, b) = (temp("track-a"), temp("track-b"));
        record(&a, 10, "", &|_, _| {});
        record(&b, 10, "", &|s, t| {
            if s == 7 {
                t[1] = track(0xB2, 310_000_001);
            }
        });
        let c = compare(&a, &b, Some(10)).unwrap();
        assert_eq!((c.seconds, c.identical), (10, 9));
        assert_eq!(c.differences.len(), 1);
        let (second, _, why) = &c.differences[0];
        assert_eq!(*second, 7);
        assert!(why.contains("track 0000B2 differs in latitude"), "{why}");
        assert_ne!(c.tracks_chain[0], c.tracks_chain[1]);
    }

    // Derivation: a track present in one record and absent in the other at second 3, and a count
    // that differs with it, are both said, with the address.
    // REQ: OA-REG-097
    #[test]
    fn a_track_in_one_record_only_is_said_with_its_address() {
        let (a, b) = (temp("only-a"), temp("only-b"));
        record(&a, 6, "", &|_, _| {});
        record(&b, 6, "", &|s, t| {
            if s == 3 {
                t.push(track(0xC3, 320_000_000));
            }
        });
        let c = compare(&a, &b, Some(6)).unwrap();
        let why = &c.differences[0].2;
        assert_eq!(c.differences[0].0, 3);
        assert!(
            why.contains("track count 2 against 3") && why.contains("only in the second (0000C3)"),
            "{why}"
        );
    }

    // Derivation: an episode that is over at second 4 in the first record and at second 5 in the
    // second is open in one and not the other at second 5 alone; an episode in the second only is
    // different from its start (second 7) on, to the end of the seconds compared (second 9). A
    // closed episode that differs in a peak field only is a difference at its start second.
    // REQ: OA-REG-097
    #[test]
    fn alert_episodes_are_compared_per_second_and_by_field() {
        let (a, b) = (temp("alert-a"), temp("alert-b"));
        let first = ep("closed", 1, 4, "90");
        record(&a, 10, &first, &|_, _| {});
        let second = format!(
            "{}{}",
            ep("closed", 1, 5, "90"),
            "closed\t3\t4\t".to_string()
                + &(T0 + 7_000_000_000).to_string()
                + "\t"
                + &(T0 + 20_000_000_000).to_string()
                + "\t0\t10\n"
        );
        record(&b, 10, &second, &|_, _| {});
        let c = compare(&a, &b, Some(10)).unwrap();
        assert_eq!(c.tracks_identical, 10);
        let list: Vec<u32> = c.differences.iter().map(|d| d.0).collect();
        assert_eq!(list, vec![5, 7, 8, 9], "{:?}", c.differences);
        assert!(c.differences[1].2.contains("is in the second only"));
        let (a2, b2) = (temp("field-a"), temp("field-b"));
        record(&a2, 10, &ep("closed", 1, 4, "90"), &|_, _| {});
        record(&b2, 10, &ep("closed", 1, 4, "91"), &|_, _| {});
        let c = compare(&a2, &b2, Some(10)).unwrap();
        assert_eq!(c.identical, 9);
        assert_eq!(c.differences[0].0, 1);
        assert!(
            c.differences[0].2.contains("differs in min_h_miss_m"),
            "{:?}",
            c.differences
        );
    }

    // Derivation: a first record shorter than the seconds asked for, and a second one that ends first,
    // are errors, not a comparison of what is there.
    // REQ: OA-REG-097
    #[test]
    fn a_record_too_short_is_refused() {
        let (a, b) = (temp("short-a"), temp("short-b"));
        record(&a, 4, "", &|_, _| {});
        record(&b, 3, "", &|_, _| {});
        assert!(compare(&a, &b, Some(5)).is_err());
        assert!(compare(&a, &b, None)
            .unwrap_err()
            .contains("ends at update 3"));
    }

    // Derivation: an episode over at second 6 that only the second record lists, with the compared
    // seconds ending at 9, was over 3 s before the last second; one still open at the end that only the
    // second lists is counted apart.
    // REQ: OA-REG-097
    #[test]
    fn an_episode_only_in_the_second_says_how_long_before_the_last_second_it_ended() {
        let (a, b) = (temp("over-a"), temp("over-b"));
        record(&a, 10, "", &|_, _| {});
        record(
            &b,
            10,
            &format!("{}{}", ep("closed", 2, 6, "1"), ep("closed", 8, 30, "1")),
            &|_, _| {},
        );
        let c = compare(&a, &b, Some(10)).unwrap();
        assert_eq!(
            (c.only_second, c.only_second_over_s, c.only_first),
            ((1, 1), 3, 0)
        );
        assert!(report(&c, "bounded", "continuous")
            .contains("the longest over 3 s before the last second"));
    }

    // Derivation: the first record ends with an episode held from second 2 to 5; the second goes on
    // with it. Ended at 7 with a smaller miss is a match (its last conflict is later, its smallest
    // miss no larger, the same peak); a larger smallest miss, an end before the first's, and the same
    // end with another miss each differ, at the episode's first second. Held to the last second
    // compared (9) in both, the seconds are identical in the alerts.
    // REQ: OA-REG-097
    #[test]
    fn an_episode_held_at_the_end_is_compared_on_what_its_end_time_fixes() {
        let held = ep("held", 2, 5, "90");
        let cases = [
            (ep("closed", 2, 7, "80"), true),
            (ep("closed", 2, 7, "95"), false),
            (ep("closed", 2, 4, "90"), false),
            (ep("closed", 2, 5, "91"), false),
            (ep("closed", 2, 5, "90"), true),
        ];
        for (n, (second, matches)) in cases.iter().enumerate() {
            let (a, b) = (temp(&format!("held-a{n}")), temp(&format!("held-b{n}")));
            record(&a, 10, &held, &|_, _| {});
            record(&b, 10, second, &|_, _| {});
            let c = compare(&a, &b, Some(10)).unwrap();
            assert_eq!(c.held, usize::from(n != 2), "{n}");
            assert_eq!(
                c.differences.is_empty(),
                *matches,
                "{n}: {:?}",
                c.differences
            );
            if *matches {
                assert_eq!(c.identical, 10, "{n}");
            } else {
                // An end before the first's is seen as the second it is open in one alone (5).
                assert_eq!(c.differences[0].0, if n == 2 { 5 } else { 2 }, "{n}");
            }
        }
    }
}
