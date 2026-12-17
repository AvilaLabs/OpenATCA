//! Reads the record stream of the simple thread (`dissimilar/FORMAT.md`, version DIS2), from a file
//! that is still being written or from a pipe, one complete line at a time. Written from the format
//! page alone.

use std::collections::BTreeMap;

/// One track line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct STrack {
    pub addr: u32,
    pub lat_e7: i64,
    pub lon_e7: i64,
    pub alt_ft: Option<i64>,
    /// `A`, `C` or `G`.
    pub state: char,
}

/// One cycle (a block with its `E` line).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SCycle {
    pub time_ms: i64,
    pub tracks: Vec<STrack>,
    /// Open pairs, address-ordered, with the cycle in which each opened.
    pub pairs: Vec<(u32, u32, i64)>,
    pub health: BTreeMap<String, String>,
}

impl SCycle {
    pub fn health_i(&self, key: &str) -> i64 {
        self.health
            .get(key)
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }
    /// Whether the cycle says it is complete and healthy.
    pub fn healthy(&self) -> bool {
        self.health.get("status").is_some_and(|s| s == "ok")
    }
}

/// What the stream held.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SItem {
    Cycle(SCycle),
    Heartbeat {
        wall_ms: i64,
        input_age_ms: i64,
        last_cycle_ms: i64,
    },
    End {
        last_cycle_ms: i64,
        reason: String,
    },
}

/// The incremental reader.
#[derive(Default)]
pub struct SimpleTail {
    buf: Vec<u8>,
    at: usize,
    seen_header: bool,
    block: Option<SCycle>,
    /// Blocks dropped because their lines did not agree with their `E` line, or had no `E`.
    pub bad_blocks: u64,
    /// Lines of a kind this reader does not know, ignored.
    pub unknown_lines: u64,
}

fn num<T: std::str::FromStr>(f: Option<&str>) -> Option<T> {
    f?.parse().ok()
}

fn hex(f: Option<&str>) -> Option<u32> {
    u32::from_str_radix(f?, 16).ok()
}

impl SimpleTail {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds bytes read from the stream.
    pub fn push(&mut self, bytes: &[u8]) {
        if self.at > 0 && self.at >= self.buf.len() / 2 {
            self.buf.drain(..self.at);
            self.at = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    /// The next item, `Ok(None)` when no complete line is waiting, `Err` for a stream that is not
    /// a DIS2 stream.
    pub fn next_item(&mut self) -> Result<Option<SItem>, String> {
        loop {
            let rest = self.buf.get(self.at..).unwrap_or(&[]);
            let Some(nl) = rest.iter().position(|&b| b == b'\n') else {
                return Ok(None);
            };
            let line = String::from_utf8_lossy(rest.get(..nl).unwrap_or(&[])).into_owned();
            self.at += nl + 1;
            if !self.seen_header {
                let mut f = line.split(' ');
                if f.next() != Some("DIS2") {
                    return Err(format!("not a DIS2 stream: first line {line:?}"));
                }
                self.seen_header = true;
                continue;
            }
            if let Some(item) = self.line(&line) {
                return Ok(Some(item));
            }
        }
    }

    fn line(&mut self, line: &str) -> Option<SItem> {
        let mut f = line.split(' ');
        match f.next()? {
            "B" => {
                if self.block.is_some() {
                    self.bad_blocks += 1;
                }
                self.block = Some(SCycle {
                    time_ms: num(f.next())?,
                    ..SCycle::default()
                });
                None
            }
            "T" => {
                let (Some(b), Some(addr)) = (self.block.as_mut(), hex(f.next())) else {
                    return None;
                };
                let lat_e7 = num(f.next())?;
                let lon_e7 = num(f.next())?;
                let alt = f.next()?;
                let alt_ft = if alt == "-" { None } else { alt.parse().ok() };
                let _ve: i64 = num(f.next())?;
                let _vn: i64 = num(f.next())?;
                let state = f.next()?.chars().next()?;
                b.tracks.push(STrack {
                    addr,
                    lat_e7,
                    lon_e7,
                    alt_ft,
                    state,
                });
                None
            }
            "P" => {
                let b = self.block.as_mut()?;
                let (a, c) = (hex(f.next())?, hex(f.next())?);
                let first: i64 = num(f.next())?;
                b.pairs.push((a, c, first));
                None
            }
            "H" => {
                let b = self.block.as_mut()?;
                for kv in f {
                    if let Some((k, v)) = kv.split_once('=') {
                        b.health.insert(k.to_string(), v.to_string());
                    }
                }
                None
            }
            "E" => {
                let b = self.block.take()?;
                let (t, nt, np): (i64, usize, usize) =
                    (num(f.next())?, num(f.next())?, num(f.next())?);
                if t != b.time_ms || nt != b.tracks.len() || np != b.pairs.len() {
                    self.bad_blocks += 1;
                    return None;
                }
                Some(SItem::Cycle(b))
            }
            "K" => Some(SItem::Heartbeat {
                wall_ms: num(f.next())?,
                input_age_ms: num(f.next())?,
                last_cycle_ms: num(f.next())?,
            }),
            "Z" => Some(SItem::End {
                last_cycle_ms: num(f.next())?,
                reason: f.collect::<Vec<_>>().join(" "),
            }),
            _ => {
                self.unknown_lines += 1;
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    const BLOCK: &str =
        "DIS2 dis-thread 0.1.0\nB 5000\nT a00001 300000000 -820000000 35000 100 -5 A 700\n\
        T a00002 300100000 -820000000 - 0 0 C 9000\nP a00001 a00002 4000 4000 1 60000\n\
        H wall_ms=42 input_age_ms=7 status=ok confirmed=2\nE 5000 2 1\n";

    // Derivation: a block written as FORMAT.md gives it reads as one cycle with two tracks (one with
    // an absent altitude), one pair that opened at 4,000 ms and the health keys.
    // REQ: OA-DIS-013
    #[test]
    fn a_block_reads_as_a_cycle() {
        let mut t = SimpleTail::new();
        t.push(BLOCK.as_bytes());
        let item = t.next_item().unwrap();
        assert!(matches!(item, Some(SItem::Cycle(_))));
        let Some(SItem::Cycle(c)) = item else {
            return;
        };
        assert_eq!(c.time_ms, 5000);
        assert_eq!(c.tracks.len(), 2);
        assert_eq!(c.tracks[0].addr, 0xa00001);
        assert_eq!(c.tracks[1].alt_ft, None);
        assert_eq!(c.tracks[1].state, 'C');
        assert_eq!(c.pairs, vec![(0xa00001, 0xa00002, 4000)]);
        assert!(c.healthy());
        assert_eq!(c.health_i("input_age_ms"), 7);
        assert!(t.next_item().unwrap().is_none());
    }

    // Derivation: a block cut at any byte gives nothing until its last line is whole; feeding the
    // stream one byte at a time gives the same cycle as feeding it at once.
    // REQ: OA-DIS-013
    #[test]
    fn a_partial_line_waits() {
        let mut t = SimpleTail::new();
        let mut got = Vec::new();
        for b in BLOCK.as_bytes() {
            t.push(&[*b]);
            while let Some(i) = t.next_item().unwrap() {
                got.push(i);
            }
        }
        assert_eq!(got.len(), 1);
    }

    // Derivation: an E line whose counts do not match the block, a B inside a block and a stream
    // that does not start with DIS2 (a DIS1 stream included) are each refused: the first two as a counted bad block, the
    // last as an error.
    // REQ: OA-DIS-013
    #[test]
    fn disagreeing_blocks_and_foreign_streams_are_refused() {
        let mut t = SimpleTail::new();
        t.push(b"DIS2 x\nB 1000\nE 1000 1 0\nB 2000\nB 3000\nE 3000 0 0\nZ 3000 end_of_input\n");
        let items: Vec<SItem> = std::iter::from_fn(|| t.next_item().unwrap()).collect();
        assert_eq!(t.bad_blocks, 2);
        assert!(matches!(items[0], SItem::Cycle(ref c) if c.time_ms == 3000));
        assert!(matches!(items[1], SItem::End { .. }));
        let mut bad = SimpleTail::new();
        bad.push(b"DIS1 x\n");
        assert!(bad.next_item().is_err());
    }

    // Derivation: a heartbeat line and a line of a kind this reader does not know: the first is an
    // item, the second is counted and skipped without ending the stream.
    // REQ: OA-DIS-013
    #[test]
    fn heartbeats_and_unknown_lines() {
        let mut t = SimpleTail::new();
        t.push(b"DIS2 x\nQ future record\nK 123 4500 9000\n");
        assert_eq!(
            t.next_item().unwrap(),
            Some(SItem::Heartbeat {
                wall_ms: 123,
                input_age_ms: 4500,
                last_cycle_ms: 9000
            })
        );
        assert_eq!(t.unknown_lines, 1);
    }
}
