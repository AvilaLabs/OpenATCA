//! The live comparison: the session's record directory and the simple thread's stream are read while
//! both are written, joined by the second of input time, and compared each second. A selector marks
//! the simple thread as the source when the session's output goes stale.
//!
//! The mark is a drill's marker, not a transfer of authority: what the controller sees and who may
//! switch it belong to the display interface (row w2-73) and the facility's procedure.

use crate::compare::{Config, Totals};
use crate::main_tail::{MFrame, MainTail};
use crate::simple_tail::{SCycle, SItem, SimpleTail};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Most seconds held on one side waiting for the other.
const MAX_PENDING: usize = 7_200;

/// Which output is marked as the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Main,
    Simple,
}

/// What the switch to the simple thread was.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Switch {
    pub wall_ms: i64,
    /// Wall time from the session's last update to the mark, ms.
    pub main_age_ms: i64,
    /// Input time of the session's last update, ms.
    pub main_last_time_ms: i64,
    /// Input time of the simple thread's latest cycle at the mark, ms.
    pub simple_time_ms: i64,
    /// Pairs open in the simple thread at the mark.
    pub simple_pairs: u64,
    /// Pairs open in the session's last update (`None` when not read).
    pub main_pairs: Option<u64>,
    pub simple_tracks: u64,
    pub main_tracks: u64,
}

/// What a live comparison is given.
#[derive(Clone, Debug)]
pub struct LiveConfig {
    pub main_dir: PathBuf,
    pub simple_path: PathBuf,
    pub want_open: bool,
    pub compare: Config,
    /// Wall time without a session update after which its output is stale.
    pub stale: Duration,
}

/// The state of one live comparison.
pub struct Live {
    cfg: LiveConfig,
    main: MainTail,
    simple_file: Option<File>,
    simple: SimpleTail,
    totals: Totals,
    pend_main: BTreeMap<i64, MFrame>,
    pend_simple: BTreeMap<i64, SCycle>,
    pub main_last_wall: Option<Instant>,
    pub main_last: Option<(i64, u64, Option<u64>)>,
    pub simple_last_wall: Option<Instant>,
    simple_last: Option<(i64, u64, u64, bool)>,
    pub simple_ended: Option<String>,
    pub source: Source,
    pub switch: Option<Switch>,
    pub error: Option<String>,
    last_w: Instant,
}

fn open_for_read(p: &Path) -> Result<Option<File>, String> {
    match oa_sealed::open(p) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("{}: {e}", p.display())),
    }
}

impl Live {
    pub fn new(cfg: LiveConfig, now: Instant) -> Self {
        Self {
            main: MainTail::new(&cfg.main_dir, cfg.want_open),
            cfg,
            simple_file: None,
            simple: SimpleTail::new(),
            totals: Totals::new(),
            pend_main: BTreeMap::new(),
            pend_simple: BTreeMap::new(),
            main_last_wall: None,
            main_last: None,
            simple_last_wall: None,
            simple_last: None,
            simple_ended: None,
            source: Source::Main,
            switch: None,
            error: None,
            last_w: now,
        }
    }

    /// One round of reading and comparing. Appends report lines to `out`: `M` for each session
    /// update, `S` for each simple cycle, `R` for each joined second, `X` for the mark, `W` once a
    /// wall second. `W` carries the running counts of compared tracks (`both`) and of those whose
    /// two positions differ by more than the gate (`pos_far`), one for each track and second
    /// (OA-DIS-034).
    pub fn poll(&mut self, now: Instant, wall_ms: i64, out: &mut Vec<String>) {
        if let Err(e) = self.read(now, wall_ms, out) {
            self.error.get_or_insert(e);
        }
        self.join(wall_ms, out);
        self.select(now, wall_ms, out);
    }

    fn read(&mut self, now: Instant, wall_ms: i64, out: &mut Vec<String>) -> Result<(), String> {
        self.main.poll()?;
        for f in self.main.take() {
            self.main_last_wall = Some(now);
            self.main_last = Some((
                f.time_ms,
                f.tracks.len() as u64,
                f.pairs.as_ref().map(|p| p.len() as u64),
            ));
            out.push(format!(
                "M\ttime_ms={}\twall_ms={}\ttracks={}\tpairs={}",
                f.time_ms,
                wall_ms,
                f.tracks.len(),
                f.pairs
                    .as_ref()
                    .map_or_else(|| "-".to_string(), |p| p.len().to_string())
            ));
            self.pend_main.insert(f.time_ms, f);
        }
        if self.simple_file.is_none() {
            self.simple_file = open_for_read(&self.cfg.simple_path)?;
        }
        if let Some(file) = self.simple_file.as_mut() {
            let mut buf = vec![0u8; 1 << 16];
            loop {
                let n = file
                    .read(&mut buf)
                    .map_err(|e| format!("simple stream: {e}"))?;
                if n == 0 {
                    break;
                }
                self.simple.push(buf.get(..n).unwrap_or(&[]));
            }
        }
        while let Some(item) = self.simple.next_item()? {
            match item {
                SItem::Cycle(c) => {
                    self.simple_last_wall = Some(now);
                    self.simple_last = Some((
                        c.time_ms,
                        c.tracks.len() as u64,
                        c.pairs.len() as u64,
                        c.healthy(),
                    ));
                    out.push(format!(
                        "S\ttime_ms={}\twall_ms={}\twritten_ms={}\ttracks={}\tpairs={}\tstatus={}\tinput_age_ms={}\tcycle_us={}",
                        c.time_ms,
                        wall_ms,
                        c.health_i("wall_ms"),
                        c.tracks.len(),
                        c.pairs.len(),
                        c.health.get("status").map_or("?", String::as_str),
                        c.health_i("input_age_ms"),
                        c.health_i("cycle_us")
                    ));
                    self.pend_simple.insert(c.time_ms, c);
                }
                SItem::Heartbeat { .. } => self.simple_last_wall = Some(now),
                SItem::End { reason, .. } => self.simple_ended = Some(reason),
            }
        }
        Ok(())
    }

    fn join(&mut self, wall_ms: i64, out: &mut Vec<String>) {
        loop {
            let (Some((&tm, _)), Some((&ts, _))) =
                (self.pend_main.iter().next(), self.pend_simple.iter().next())
            else {
                break;
            };
            if tm == ts {
                if let (Some(m), Some(s)) =
                    (self.pend_main.remove(&tm), self.pend_simple.remove(&ts))
                {
                    let r = self.totals.second(&m, &s, &self.cfg.compare);
                    out.push(r.line(wall_ms));
                }
            } else if tm < ts {
                self.pend_main.remove(&tm);
                self.totals.unjoined_main += 1;
            } else {
                self.pend_simple.remove(&ts);
                self.totals.unjoined_simple += 1;
            }
        }
        // One side far ahead of the other: drop its oldest, counted.
        while self.pend_main.len() > MAX_PENDING {
            if let Some((&k, _)) = self.pend_main.iter().next() {
                self.pend_main.remove(&k);
                self.totals.unjoined_main += 1;
            }
        }
        while self.pend_simple.len() > MAX_PENDING {
            if let Some((&k, _)) = self.pend_simple.iter().next() {
                self.pend_simple.remove(&k);
                self.totals.unjoined_simple += 1;
            }
        }
    }

    fn select(&mut self, now: Instant, wall_ms: i64, out: &mut Vec<String>) {
        if self.source == Source::Main {
            if let (Some(last), Some((mt, mtracks, mpairs))) = (self.main_last_wall, self.main_last)
            {
                let age = now.duration_since(last);
                let simple_ok = self
                    .simple_last_wall
                    .is_some_and(|w| now.duration_since(w) < self.cfg.stale)
                    && self.simple_last.is_some_and(|(_, _, _, healthy)| healthy);
                if age >= self.cfg.stale && simple_ok {
                    let (st, stracks, spairs, _) = self.simple_last.unwrap_or_default();
                    let sw = Switch {
                        wall_ms,
                        main_age_ms: i64::try_from(age.as_millis()).unwrap_or(i64::MAX),
                        main_last_time_ms: mt,
                        simple_time_ms: st,
                        simple_pairs: spairs,
                        main_pairs: mpairs,
                        simple_tracks: stracks,
                        main_tracks: mtracks,
                    };
                    out.push(format!(
                        "X\tselect=simple\twall_ms={}\treason=main_stale\tmain_age_ms={}\tmain_last_time_ms={}\tsimple_time_ms={}\tsimple_tracks={}\tmain_tracks={}\tsimple_pairs={}\tmain_pairs={}",
                        sw.wall_ms, sw.main_age_ms, sw.main_last_time_ms, sw.simple_time_ms, sw.simple_tracks,
                        sw.main_tracks, sw.simple_pairs, sw.main_pairs.map_or_else(|| "-".to_string(), |p| p.to_string())
                    ));
                    self.switch = Some(sw);
                    self.source = Source::Simple;
                }
            }
        }
        if now.duration_since(self.last_w) >= Duration::from_secs(1) {
            self.last_w = now;
            let age = |w: Option<Instant>| {
                w.map_or(-1, |w| {
                    i64::try_from(now.duration_since(w).as_millis()).unwrap_or(i64::MAX)
                })
            };
            let sum = &self.totals.sum;
            out.push(format!(
                "W\twall_ms={}\tsource={}\tmain_age_ms={}\tsimple_age_ms={}\tboth={}\tpos_far={}",
                wall_ms,
                if self.source == Source::Main {
                    "main"
                } else {
                    "simple"
                },
                age(self.main_last_wall),
                age(self.simple_last_wall),
                sum.both,
                sum.pos_far
            ));
        }
    }

    /// The text of the whole run.
    pub fn summary(&self) -> String {
        let mut s = self.totals.summary(5);
        if let Some(sw) = &self.switch {
            s.push_str(&format!(
                "SELECT simple marked as the source at wall {} ms, {} ms after the session's last update (input time {} ms); simple at {} ms with {} tracks and {} open pairs; session's last update had {} tracks and {} open pairs\n",
                sw.wall_ms, sw.main_age_ms, sw.main_last_time_ms, sw.simple_time_ms, sw.simple_tracks, sw.simple_pairs,
                sw.main_tracks, sw.main_pairs.map_or_else(|| "unknown".to_string(), |p| p.to_string())
            ));
        } else {
            s.push_str("SELECT no switch: the session's output stayed fresh or the simple thread was not healthy\n");
        }
        s
    }

    pub fn totals(&self) -> &Totals {
        &self.totals
    }

    pub fn bad_blocks(&self) -> (u64, u64) {
        (self.main.bad_blocks, self.simple.bad_blocks)
    }
}
