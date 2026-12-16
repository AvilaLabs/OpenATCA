//! The takeover drill's parts: the hour's frames cut from a clip, the poisoned copy, the paced feed
//! to the simple thread, and the figures read back from the comparator's report.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{Read, Write};

/// One frame of the input and the input time it belongs to, Unix ns. Garbage inserted between
/// frames carries the time of the frame before it.
pub type Chunk = (i64, Vec<u8>);

const HEADER: usize = 36;

fn le_i64(b: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

fn le_u32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// The frames of `clip` whose time is in `[from_s, to_s)` (Unix seconds), whole and unchanged. The
/// clip is read once, in order; a damaged frame ends the cut with an error.
pub fn cut_window(clip: &mut dyn Read, from_s: i64, to_s: i64) -> Result<Vec<Chunk>, String> {
    let (from_ns, to_ns) = (from_s * 1_000_000_000, to_s * 1_000_000_000);
    let mut out = Vec::new();
    let mut head = [0u8; HEADER];
    loop {
        match clip.read_exact(&mut head) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("clip: {e}")),
        }
        if head.get(..4) != Some(b"OAF1") {
            return Err("clip: a frame does not start with OAF1".to_string());
        }
        let t = le_i64(&head, 16).ok_or("clip: short header")?;
        let len = le_u32(&head, 32).ok_or("clip: short header")? as usize;
        if len > 4 * 1024 * 1024 {
            return Err("clip: a frame is longer than 4 MiB".to_string());
        }
        let mut rest = vec![0u8; len + 4];
        clip.read_exact(&mut rest)
            .map_err(|e| format!("clip: {e}"))?;
        if t >= to_ns {
            break;
        }
        if t >= from_ns {
            let mut frame = head.to_vec();
            frame.extend_from_slice(&rest);
            out.push((t, frame));
        }
    }
    Ok(out)
}

/// What the poison does, in order, starting at chunk `at`: 4 KiB of bytes that are not frames; five
/// frames with one payload byte changed (CRC fails); one frame with every latitude 95 degrees; three
/// frames with every report time a day later (a clock fault).
pub fn poison(chunks: &[Chunk], at: usize) -> Vec<Chunk> {
    let mut out: Vec<Chunk> = Vec::with_capacity(chunks.len() + 1);
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    for (i, (t, frame)) in chunks.iter().enumerate() {
        if i == at {
            let mut junk = Vec::with_capacity(4096);
            while junk.len() < 4096 {
                seed = seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                junk.push((seed >> 56) as u8 | 0x80);
            }
            out.push((*t, junk));
        }
        let mut f = frame.clone();
        match i.checked_sub(at) {
            Some(k) if k < 5 => {
                let mid = HEADER + 20.min(f.len().saturating_sub(HEADER + 5));
                if let Some(b) = f.get_mut(mid) {
                    *b ^= 0x55;
                }
            }
            Some(5) => edit_records(&mut f, |r| {
                if let Some(s) = r.get_mut(4..8) {
                    s.copy_from_slice(&950_000_000i32.to_le_bytes());
                }
            }),
            Some(k) if (6..9).contains(&k) => edit_records(&mut f, |r| {
                if let Some(s) = r.get_mut(24..32) {
                    let t = i64::from_le_bytes(s.try_into().unwrap_or([0; 8]));
                    s.copy_from_slice(&(t + 86_400_000_000_000).to_le_bytes());
                }
            }),
            _ => {}
        }
        out.push((*t, f));
    }
    out
}

/// Applies `edit` to each 80-byte record of the frame's payload and writes a good CRC again.
fn edit_records(frame: &mut [u8], edit: impl Fn(&mut [u8])) {
    let n = frame.len();
    if n < HEADER + 16 + 4 {
        return;
    }
    let rec = if frame.get(HEADER..HEADER + 4) == Some(b"ADS1") {
        64
    } else {
        80
    };
    if let Some(body) = frame.get_mut(HEADER + 16..n - 4) {
        for r in body.chunks_exact_mut(rec) {
            edit(r);
        }
    }
    let crc = oa_zip::crc32(frame.get(..n - 4).unwrap_or(&[]));
    if let Some(tail) = frame.get_mut(n - 4..) {
        tail.copy_from_slice(&crc.to_le_bytes());
    }
}

/// Writes the chunks to a file as one stream.
pub fn write_stream(chunks: &[Chunk], out: &mut dyn Write) -> std::io::Result<()> {
    for (_, c) in chunks {
        out.write_all(c)?;
    }
    out.flush()
}

/// Sends the chunks to `out`, each at its time scaled by `speed` from the first, and returns the
/// number of chunks sent. A write that fails (the reader is gone) ends the feed.
pub fn paced_feed(
    chunks: &[Chunk],
    speed: f64,
    out: &mut dyn Write,
    stop: &dyn Fn() -> bool,
) -> usize {
    let start = std::time::Instant::now();
    let t0 = chunks.first().map_or(0, |c| c.0);
    for (i, (t, bytes)) in chunks.iter().enumerate() {
        let due = std::time::Duration::from_secs_f64(((*t - t0).max(0) as f64 / 1e9) / speed);
        loop {
            if stop() {
                return i;
            }
            let now = start.elapsed();
            if now >= due {
                break;
            }
            std::thread::sleep((due - now).min(std::time::Duration::from_millis(20)));
        }
        if out.write_all(bytes).and_then(|()| out.flush()).is_err() {
            return i;
        }
    }
    chunks.len()
}

fn field<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split('\t')
        .find_map(|f| f.strip_prefix(key)?.strip_prefix('='))
}

fn field_i(line: &str, key: &str) -> Option<i64> {
    field(line, key)?.parse().ok()
}

/// The figures of a drill, read from the comparator's report.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DrillFigures {
    pub main_updates: u64,
    pub main_last_wall_ms: Option<i64>,
    pub main_last_time_ms: Option<i64>,
    pub simple_cycles: u64,
    /// Consecutive simple cycles whose input times are not one second apart.
    pub simple_time_gaps: u64,
    /// Longest wall time between two writes of the simple thread, by its own clock, whole run.
    pub simple_max_wall_gap_ms: i64,
    /// The same, among the cycles written from the injection to ten seconds after the mark.
    pub simple_max_wall_gap_after_ms: i64,
    pub switch_wall_ms: Option<i64>,
    pub detect_ms: Option<i64>,
    pub tracks_before: Option<i64>,
    pub tracks_after: Option<i64>,
    pub pairs_before: Option<i64>,
    pub pairs_after: Option<i64>,
    pub main_pairs_at_switch: Option<i64>,
    pub simple_pairs_at_switch: Option<i64>,
    /// The simple thread's status in every cycle written after the injection that was not `ok`.
    pub simple_degraded_after: u64,
}

/// Reads the report. `inject_wall_ms` is when the fault was made; with `None` the last update of the
/// session is taken as the start of the fault.
pub fn figures(report: &str, inject_wall_ms: Option<i64>) -> DrillFigures {
    let mut f = DrillFigures::default();
    let mut simple: Vec<(i64, i64, i64, i64, bool)> = Vec::new(); // time, written, tracks, pairs, ok
    let mut mtimes: BTreeMap<i64, i64> = BTreeMap::new();
    for line in report.lines() {
        match line.chars().next() {
            Some('M') => {
                f.main_updates += 1;
                f.main_last_wall_ms = field_i(line, "wall_ms");
                f.main_last_time_ms = field_i(line, "time_ms");
                if let (Some(t), Some(w)) = (field_i(line, "time_ms"), field_i(line, "wall_ms")) {
                    mtimes.insert(w, t);
                }
            }
            Some('S') => {
                f.simple_cycles += 1;
                simple.push((
                    field_i(line, "time_ms").unwrap_or(0),
                    field_i(line, "written_ms").unwrap_or(0),
                    field_i(line, "tracks").unwrap_or(0),
                    field_i(line, "pairs").unwrap_or(0),
                    field(line, "status") == Some("ok"),
                ));
            }
            Some('X') => {
                f.switch_wall_ms = field_i(line, "wall_ms");
                f.main_pairs_at_switch = field_i(line, "main_pairs");
                f.simple_pairs_at_switch = field_i(line, "simple_pairs");
            }
            _ => {}
        }
    }
    let start = inject_wall_ms.or(f.main_last_wall_ms);
    if let (Some(sw), Some(st)) = (f.switch_wall_ms, start) {
        f.detect_ms = Some(sw - st);
    }
    for w in simple.windows(2) {
        if let [a, b] = w {
            f.simple_time_gaps += u64::from(b.0 - a.0 != 1000);
            f.simple_max_wall_gap_ms = f.simple_max_wall_gap_ms.max(b.1 - a.1);
            if let (Some(st), Some(sw)) = (start, f.switch_wall_ms) {
                if a.1 >= st && b.1 <= sw + 10_000 {
                    f.simple_max_wall_gap_after_ms = f.simple_max_wall_gap_after_ms.max(b.1 - a.1);
                }
            }
        }
    }
    if let Some(st) = start {
        f.tracks_before = simple.iter().rev().find(|c| c.1 <= st).map(|c| c.2);
        f.pairs_before = simple.iter().rev().find(|c| c.1 <= st).map(|c| c.3);
        if let Some(sw) = f.switch_wall_ms {
            f.tracks_after = simple.iter().find(|c| c.1 >= sw).map(|c| c.2);
            f.pairs_after = simple.iter().find(|c| c.1 >= sw).map(|c| c.3);
        }
        f.simple_degraded_after = simple.iter().filter(|c| c.1 >= st && !c.4).count() as u64;
    }
    f
}

impl DrillFigures {
    pub fn text(&self) -> String {
        let show = |v: Option<i64>| v.map_or_else(|| "none".to_string(), |x| x.to_string());
        let mut s = String::new();
        let _ = writeln!(
            s,
            "session updates read: {}; last at wall {} ms (input time {} ms)",
            self.main_updates,
            show(self.main_last_wall_ms),
            show(self.main_last_time_ms)
        );
        let _ = writeln!(s, "simple cycles: {}; input-time gaps (not one second between cycles): {}; longest wall time between two writes: {} ms; longest from the fault to ten seconds after the mark: {} ms; degraded cycles after the fault: {}", self.simple_cycles, self.simple_time_gaps, self.simple_max_wall_gap_ms, self.simple_max_wall_gap_after_ms, self.simple_degraded_after);
        let _ = writeln!(
            s,
            "marked simple as the source at wall {} ms; detection time (fault to mark): {} ms",
            show(self.switch_wall_ms),
            show(self.detect_ms)
        );
        let _ = writeln!(s, "simple picture just before the fault: {} tracks, {} open pairs; first cycle after the mark: {} tracks, {} open pairs", show(self.tracks_before), show(self.pairs_before), show(self.tracks_after), show(self.pairs_after));
        let _ = writeln!(
            s,
            "alerts open at the mark: simple {}; the session's last update {}",
            show(self.simple_pairs_at_switch),
            show(self.main_pairs_at_switch)
        );
        s
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    /// A frame of the clip's form: header, an ADS3 payload of `n` records, CRC.
    fn frame(t_ns: i64, n: usize) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(b"ADS3");
        p.extend_from_slice(&80u16.to_le_bytes());
        p.extend_from_slice(&[0, 0]);
        p.extend_from_slice(&(n as u32).to_le_bytes());
        p.extend_from_slice(&[0; 4]);
        for i in 0..n {
            let mut r = [0u8; 80];
            r[0..4].copy_from_slice(&(0xa00000u32 + i as u32).to_le_bytes());
            r[4..8].copy_from_slice(&300_000_000i32.to_le_bytes());
            r[24..32].copy_from_slice(&t_ns.to_le_bytes());
            p.extend_from_slice(&r);
        }
        let mut f = Vec::new();
        f.extend_from_slice(b"OAF1");
        f.extend_from_slice(&[1, 2, 0, 0]);
        f.extend_from_slice(&0u64.to_le_bytes());
        f.extend_from_slice(&t_ns.to_le_bytes());
        f.extend_from_slice(&(t_ns / 1_000_000).to_le_bytes());
        f.extend_from_slice(&(p.len() as u32).to_le_bytes());
        f.extend_from_slice(&p);
        let crc = oa_zip::crc32(&f);
        f.extend_from_slice(&crc.to_le_bytes());
        f
    }

    fn stream(from_s: i64, count: i64) -> Vec<u8> {
        (0..count)
            .flat_map(|i| frame((from_s + i) * 1_000_000_000, 2))
            .collect()
    }

    // Derivation: a clip of ten one-second frames from second 100 cut at [103, 107) gives the four
    // frames of seconds 103 to 106, byte for byte; an empty window gives none.
    // REQ: OA-DIS-016
    #[test]
    fn a_window_is_cut_whole() {
        let clip = stream(100, 10);
        let got = cut_window(&mut clip.as_slice(), 103, 107).unwrap();
        assert_eq!(got.len(), 4);
        assert_eq!(got[0].0, 103_000_000_000);
        assert_eq!(got[0].1, frame(103_000_000_000, 2));
        assert!(cut_window(&mut clip.as_slice(), 200, 300)
            .unwrap()
            .is_empty());
        assert!(cut_window(&mut b"XXXX".repeat(20).as_slice(), 0, 9).is_err());
    }

    // Derivation: the poison puts 4,096 non-frame bytes at the chosen chunk, breaks the CRC of the
    // next five frames, makes the sixth's latitudes 95 degrees with a good CRC and moves the next
    // three a day on with a good CRC; every other chunk is unchanged. The thread's reader finds all
    // the good frames after it; checked with the CRC the frames carry.
    // REQ: OA-DIS-016
    #[test]
    fn the_poison_is_what_it_says() {
        let clean = cut_window(&mut stream(100, 20).as_slice(), 0, 1000).unwrap();
        let bad = poison(&clean, 4);
        assert_eq!(bad.len(), 21);
        assert_eq!(bad[4].1.len(), 4096);
        let crc_ok = |f: &[u8]| {
            oa_zip::crc32(&f[..f.len() - 4])
                == u32::from_le_bytes(f[f.len() - 4..].try_into().unwrap())
        };
        assert!(crc_ok(&bad[3].1));
        for (k, c) in bad.iter().enumerate().take(10).skip(5) {
            assert!(!crc_ok(&c.1), "{k}");
        }
        assert!(crc_ok(&bad[10].1));
        assert_eq!(
            i32::from_le_bytes(bad[10].1[36 + 16 + 4..36 + 16 + 8].try_into().unwrap()),
            950_000_000
        );
        for (k, c) in bad.iter().enumerate().take(14).skip(11) {
            assert!(crc_ok(&c.1));
            let t = i64::from_le_bytes(c.1[36 + 16 + 24..36 + 16 + 32].try_into().unwrap());
            assert_eq!(
                t,
                100_000_000_000 + (k as i64 - 1) * 1_000_000_000 + 86_400_000_000_000
            );
        }
        for k in 14..21 {
            assert_eq!(bad[k].1, clean[k - 1].1);
        }
    }

    // Derivation: the pacer at 100 times speed sends five frames one second apart in about 40 ms
    // and no earlier than 40 ms; stop() ends it early with the count sent so far.
    // REQ: OA-DIS-016
    #[test]
    fn the_feed_is_paced_by_the_input_time() {
        let chunks = cut_window(&mut stream(100, 5).as_slice(), 0, 1000).unwrap();
        let t = std::time::Instant::now();
        let mut sink = Vec::new();
        assert_eq!(paced_feed(&chunks, 100.0, &mut sink, &|| false), 5);
        assert!(
            t.elapsed() >= std::time::Duration::from_millis(40),
            "{:?}",
            t.elapsed()
        );
        assert!(t.elapsed() < std::time::Duration::from_millis(500));
        assert_eq!(sink.len(), chunks.iter().map(|c| c.1.len()).sum::<usize>());
        assert_eq!(paced_feed(&chunks, 100.0, &mut Vec::new(), &|| true), 0);
    }

    // Derivation: a report where the session writes five updates (wall 1,000 to 5,000 ms), then goes
    // quiet, while the simple thread writes a cycle each second (written 1,000 to 12,000) and the
    // mark is made at wall 8,000 after a fault at 5,200: detection is 2,800 ms, the longest gap
    // between writes is 1,000 ms, the tracks before and after are those of the cycles at or before
    // 5,200 and at or after 8,000, and the alerts at the mark are those the X line gives.
    // REQ: OA-DIS-016
    #[test]
    fn the_figures_come_from_the_report() {
        let mut r = String::new();
        for i in 1..=5 {
            r.push_str(&format!(
                "M\ttime_ms={}\twall_ms={}\ttracks=10\tpairs=1\n",
                i * 1000,
                i * 1000
            ));
        }
        for i in 1..=12 {
            r.push_str(&format!("S\ttime_ms={}\twall_ms={}\twritten_ms={}\ttracks={}\tpairs={}\tstatus=ok\tinput_age_ms=5\tcycle_us=9\n", i * 1000, i * 1000, i * 1000, 100 + i, i / 4));
        }
        r.push_str("X\tselect=simple\twall_ms=8000\treason=main_stale\tmain_age_ms=3000\tmain_last_time_ms=5000\tsimple_time_ms=8000\tsimple_tracks=108\tmain_tracks=10\tsimple_pairs=2\tmain_pairs=1\n");
        let f = figures(&r, Some(5200));
        assert_eq!((f.main_updates, f.simple_cycles), (5, 12));
        assert_eq!(f.detect_ms, Some(2800));
        assert_eq!((f.simple_time_gaps, f.simple_max_wall_gap_ms), (0, 1000));
        assert_eq!((f.tracks_before, f.tracks_after), (Some(105), Some(108)));
        assert_eq!(
            (f.main_pairs_at_switch, f.simple_pairs_at_switch),
            (Some(1), Some(2))
        );
        assert!(f.text().contains("detection time (fault to mark): 2800 ms"));
        assert_eq!(figures(&r, None).detect_ms, Some(3000));
    }
}
