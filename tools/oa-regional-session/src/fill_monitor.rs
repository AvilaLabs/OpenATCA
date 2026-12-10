//! Fill warnings for every fixed-capacity table the running console can fill from input
//! (OA-REG-083). Each table reports `(used, capacity, refused)` once a frame; the monitor holds
//! one small state per table in a fixed array, so a frame costs constant work per table and
//! allocates nothing. Text is built only when a state changes.
//!
//! The 80 % warning, the 70 % clearing level and the rule that a full table is its own state are
//! Avila Labs' own choice; no FAA source gives them.

/// A table warns at or above this share of its capacity, percent.
pub const WARN_PERCENT: u64 = 80;
/// A warning clears only below this share, percent. Exactly this share keeps the warning.
pub const CLEAR_PERCENT: u64 = 70;

/// Every monitored table. The order is the order of the table's slot and of the status text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Table {
    Tracks,
    CaCandidates,
    CaOpenAlerts,
    CaAlertLog,
    CaEventLog,
    BaroEvidence,
    FirstReports,
    MsawOpenAlerts,
    Flights,
    InputLogRecords,
    InputLogBytes,
    ConsoleJournal,
    RejectedRows,
    EndedControls,
    LostAlertTracks,
    AlertMarkers,
    RouteRevisions,
    RouteCursors,
    NamPlans,
    ProbeFlights,
    CaOnsetOpen,
    CaOnsetRecords,
    EntryAuditChain,
}

/// How many tables are monitored.
pub const TABLE_COUNT: usize = 23;

impl Table {
    pub const ALL: [Table; TABLE_COUNT] = [
        Table::Tracks,
        Table::CaCandidates,
        Table::CaOpenAlerts,
        Table::CaAlertLog,
        Table::CaEventLog,
        Table::BaroEvidence,
        Table::FirstReports,
        Table::MsawOpenAlerts,
        Table::Flights,
        Table::InputLogRecords,
        Table::InputLogBytes,
        Table::ConsoleJournal,
        Table::RejectedRows,
        Table::EndedControls,
        Table::LostAlertTracks,
        Table::AlertMarkers,
        Table::RouteRevisions,
        Table::RouteCursors,
        Table::NamPlans,
        Table::ProbeFlights,
        Table::CaOnsetOpen,
        Table::CaOnsetRecords,
        Table::EntryAuditChain,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Table::Tracks => "track table",
            Table::CaCandidates => "conflict alert candidate pairs",
            Table::CaOpenAlerts => "conflict alert open alerts",
            Table::CaAlertLog => "conflict alert log",
            Table::CaEventLog => "conflict alert altitude-loss log",
            Table::BaroEvidence => "barometric evidence",
            Table::FirstReports => "first reports",
            Table::MsawOpenAlerts => "terrain warning open alerts",
            Table::Flights => "flight table",
            Table::InputLogRecords => "input log records",
            Table::InputLogBytes => "input log bytes",
            Table::ConsoleJournal => "console journal bytes",
            Table::RejectedRows => "rejected rows",
            Table::EndedControls => "ended alert controls",
            Table::LostAlertTracks => "lost alerting tracks",
            Table::AlertMarkers => "terrain alert markers",
            Table::RouteRevisions => "route revisions",
            Table::RouteCursors => "route cursors",
            Table::NamPlans => "NAM filed plans",
            Table::ProbeFlights => "conflict probe flights",
            Table::CaOnsetOpen => "conflict alert onset open table",
            Table::CaOnsetRecords => "conflict alert onset records",
            Table::EntryAuditChain => "entry audit chain records",
        }
    }
}

/// The capacity of a table with no limit (the entry audit chain, row w2-66): the status line says
/// NO LIMIT in place of the figure and no percentage.
pub const NO_LIMIT: u64 = u64::MAX;

/// What one table reports in one frame: entries held, entries it can hold, and the entries it has
/// turned away since start (cumulative).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FillSample {
    pub used: u64,
    pub capacity: u64,
    pub refused: u64,
}

/// The samples of one frame, indexed by [`Table`].
pub type FillSamples = [FillSample; TABLE_COUNT];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FillState {
    #[default]
    Normal,
    Warning,
    Full,
}

/// A change of state, with the figures it was raised on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FillChange {
    pub table: Table,
    pub state: FillState,
    pub used: u64,
    pub capacity: u64,
    pub refused: u64,
}

impl FillChange {
    /// The technician status line. Percentages are truncated, so 79.9 % never reads as 80.
    pub fn line(&self) -> String {
        let head = match self.state {
            FillState::Normal => "fill clear",
            FillState::Warning => "fill WARNING",
            FillState::Full => "fill FULL",
        };
        if self.capacity == NO_LIMIT {
            return format!(
                "{head}: {} {} (NO LIMIT) refused={}",
                self.table.name(),
                self.used,
                self.refused
            );
        }
        let percent = self
            .used
            .saturating_mul(100)
            .checked_div(self.capacity)
            .unwrap_or(0);
        format!(
            "{head}: {} {}/{} ({percent}%) refused={}",
            self.table.name(),
            self.used,
            self.capacity,
            self.refused
        )
    }
}

/// Raised and full counts, for the closing status line.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FillCounts {
    pub warnings: u64,
    pub fulls: u64,
}

/// One state per table.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FillMonitor {
    state: [FillState; TABLE_COUNT],
    refused: [u64; TABLE_COUNT],
    counts: FillCounts,
}

/// `used` is at least `percent` of `capacity`, in integers (no rounding).
fn at_least(used: u64, capacity: u64, percent: u64) -> bool {
    u128::from(used) * 100 >= u128::from(capacity) * u128::from(percent)
}

impl FillMonitor {
    pub fn counts(&self) -> FillCounts {
        self.counts
    }

    pub fn state(&self, table: Table) -> FillState {
        self.state.get(table as usize).copied().unwrap_or_default()
    }

    /// Takes one table's sample for this frame; returns the change, when the state changed.
    /// A table with no capacity is never warned about. A table is full when it holds its
    /// capacity or has turned away an entry since the last sample.
    pub fn observe(&mut self, table: Table, sample: FillSample) -> Option<FillChange> {
        let slot = table as usize;
        let (state, refused) = (self.state.get_mut(slot)?, self.refused.get_mut(slot)?);
        let refusing = sample.refused > *refused;
        *refused = sample.refused;
        let next = if sample.capacity == 0 {
            FillState::Normal
        } else if sample.used >= sample.capacity || refusing {
            FillState::Full
        } else if at_least(sample.used, sample.capacity, WARN_PERCENT)
            || (*state != FillState::Normal
                && at_least(sample.used, sample.capacity, CLEAR_PERCENT))
        {
            FillState::Warning
        } else {
            FillState::Normal
        };
        if next == *state {
            return None;
        }
        *state = next;
        match next {
            FillState::Warning => self.counts.warnings = self.counts.warnings.saturating_add(1),
            FillState::Full => self.counts.fulls = self.counts.fulls.saturating_add(1),
            FillState::Normal => {}
        }
        Some(FillChange {
            table,
            state: next,
            used: sample.used,
            capacity: sample.capacity,
            refused: sample.refused,
        })
    }

    /// Observes every table of a frame in order; `report` gets each change.
    pub fn observe_all(&mut self, samples: &FillSamples, report: &mut dyn FnMut(FillChange)) {
        for (table, sample) in Table::ALL.iter().zip(samples.iter()) {
            if let Some(change) = self.observe(*table, *sample) {
                report(change);
            }
        }
    }

    /// The closing line: how many warnings and full states were raised in the session.
    pub fn closing_line(&self) -> Option<String> {
        (self.counts.warnings > 0 || self.counts.fulls > 0).then(|| {
            format!(
                "fill: warnings={} full={}",
                self.counts.warnings, self.counts.fulls
            )
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn sample(used: u64, refused: u64) -> FillSample {
        FillSample {
            used,
            capacity: 1000,
            refused,
        }
    }

    fn feed(m: &mut FillMonitor, used: u64) -> Option<FillChange> {
        m.observe(Table::Tracks, sample(used, 0))
    }

    // REQ: OA-REG-083

    #[test]
    fn warns_at_exactly_eighty_percent_and_not_at_79_9() {
        let mut m = FillMonitor::default();
        assert_eq!(feed(&mut m, 799), None);
        assert_eq!(m.state(Table::Tracks), FillState::Normal);
        let change = feed(&mut m, 800).unwrap();
        assert_eq!(change.state, FillState::Warning);
        assert_eq!((change.used, change.capacity), (800, 1000));
        assert_eq!(feed(&mut m, 801), None, "no repeat while warning");
    }

    // REQ: OA-REG-083

    #[test]
    fn a_warning_holds_at_exactly_seventy_percent_and_clears_at_69_9() {
        let mut m = FillMonitor::default();
        feed(&mut m, 850);
        assert_eq!(feed(&mut m, 700), None);
        assert_eq!(m.state(Table::Tracks), FillState::Warning);
        let change = feed(&mut m, 699).unwrap();
        assert_eq!(change.state, FillState::Normal);
        assert_eq!(feed(&mut m, 799), None, "below 80 is quiet once cleared");
        assert_eq!(m.state(Table::Tracks), FillState::Normal);
    }

    // REQ: OA-REG-083

    #[test]
    fn between_the_levels_a_clear_table_stays_clear_and_a_warned_one_stays_warned() {
        let mut m = FillMonitor::default();
        assert_eq!(feed(&mut m, 750), None);
        assert_eq!(m.state(Table::Tracks), FillState::Normal);
        feed(&mut m, 800);
        assert_eq!(feed(&mut m, 750), None);
        assert_eq!(m.state(Table::Tracks), FillState::Warning);
    }

    // REQ: OA-REG-083

    #[test]
    fn full_is_its_own_state_and_leaves_to_a_warning_while_fill_stays_high() {
        let mut m = FillMonitor::default();
        feed(&mut m, 800);
        assert_eq!(feed(&mut m, 999), None);
        let full = feed(&mut m, 1000).unwrap();
        assert_eq!(full.state, FillState::Full);
        assert_eq!(feed(&mut m, 1000), None);
        let back = feed(&mut m, 999).unwrap();
        assert_eq!(back.state, FillState::Warning);
        assert_eq!(
            m.counts(),
            FillCounts {
                warnings: 2,
                fulls: 1
            }
        );
        let jump = FillMonitor::default().observe(Table::Flights, sample(1000, 0));
        assert_eq!(jump.unwrap().state, FillState::Full, "straight to full");
    }

    // REQ: OA-REG-083

    #[test]
    fn a_full_table_falls_straight_to_clear_below_seventy() {
        let mut m = FillMonitor::default();
        feed(&mut m, 1000);
        assert_eq!(feed(&mut m, 699).unwrap().state, FillState::Normal);
    }

    // REQ: OA-REG-083

    #[test]
    fn refusals_make_the_table_full_and_the_line_says_how_many() {
        let mut m = FillMonitor::default();
        let first = m.observe(Table::CaCandidates, sample(500, 0));
        assert_eq!(first, None);
        let change = m.observe(Table::CaCandidates, sample(500, 7)).unwrap();
        assert_eq!(change.state, FillState::Full);
        assert_eq!(change.refused, 7);
        assert_eq!(
            change.line(),
            "fill FULL: conflict alert candidate pairs 500/1000 (50%) refused=7"
        );
        assert_eq!(m.observe(Table::CaCandidates, sample(500, 9)), None);
        // No new refusal and half full: full ends, and 50 % is below the clearing level.
        let clear = m.observe(Table::CaCandidates, sample(500, 9)).unwrap();
        assert_eq!(clear.state, FillState::Normal);
        assert_eq!(m.counts().fulls, 1);
    }

    // REQ: OA-REG-083

    #[test]
    fn tables_are_independent_and_a_line_names_the_table_and_its_fill() {
        let mut m = FillMonitor::default();
        let mut samples: FillSamples = [FillSample::default(); TABLE_COUNT];
        if let Some(slot) = samples.get_mut(Table::Flights as usize) {
            *slot = FillSample {
                used: 6554,
                capacity: 8192,
                refused: 0,
            };
        }
        if let Some(slot) = samples.get_mut(Table::ConsoleJournal as usize) {
            *slot = FillSample {
                used: 100,
                capacity: 16 * 1024 * 1024,
                refused: 0,
            };
        }
        let mut lines = Vec::new();
        m.observe_all(&samples, &mut |c| lines.push(c.line()));
        assert_eq!(
            lines,
            vec!["fill WARNING: flight table 6554/8192 (80%) refused=0".to_string()]
        );
        assert_eq!(m.state(Table::ConsoleJournal), FillState::Normal);
        assert_eq!(m.closing_line().unwrap(), "fill: warnings=1 full=0");
        assert_eq!(FillMonitor::default().closing_line(), None);
    }

    // REQ: OA-REG-083

    #[test]
    fn a_table_with_no_capacity_and_a_huge_fill_do_not_misbehave() {
        let mut m = FillMonitor::default();
        let none = FillSample::default();
        assert_eq!(m.observe(Table::Tracks, none), None);
        let big = FillSample {
            used: u64::MAX / 2,
            capacity: u64::MAX,
            refused: 0,
        };
        assert_eq!(m.observe(Table::Tracks, big), None);
        let near = FillSample {
            used: u64::MAX / 5 * 4,
            capacity: u64::MAX,
            refused: 0,
        };
        assert_eq!(
            m.observe(Table::Tracks, near).unwrap().state,
            FillState::Warning
        );
    }

    // REQ: OA-REG-083

    #[test]
    fn every_table_has_a_distinct_name_and_its_own_slot() {
        for (index, table) in Table::ALL.iter().enumerate() {
            assert_eq!(*table as usize, index);
            for other in Table::ALL.iter().skip(index + 1) {
                assert_ne!(table.name(), other.name());
            }
        }
    }

    // REQ: OA-REG-083

    #[test]
    fn each_bounded_table_reports_its_own_capacity_when_empty() {
        let ledger = crate::ca_onset::CaOnsetLedger::new(8).unwrap();
        let [open, records] = ledger.fill();
        assert_eq!((open.used, open.capacity, open.refused), (0, 8, 0));
        assert_eq!((records.used, records.refused), (0, 0));
        assert_eq!(records.capacity, 1 << 18);

        let revisions = crate::route::route_store_new_with_capacity([0; 32], 2, false);
        assert_eq!(
            crate::route::route_fill(&revisions),
            [(0, 2), (0, crate::route::MAX_ROUTE_REVISIONS)]
        );
        let plans = crate::nam_flight::nam_flight_runtime_new(5).unwrap();
        assert_eq!(crate::nam_flight::nam_flight_fill(&plans), (0, 5));
        let probe = crate::probe_cycle::ProbeWorkspace::new(16, 4096);
        assert_eq!(probe.fill(), (0, 16));
        let ended = crate::alert_control::EndedControls::new();
        assert_eq!(
            (ended.items().len(), crate::alert_control::ENDED_CAP),
            (0, 64)
        );
    }

    // REQ: OA-REG-083

    #[test]
    fn a_replacement_in_a_replacing_table_makes_it_full_and_counts_as_refused() {
        let mut m = FillMonitor::default();
        let at = |replaced: u64| FillSample {
            used: 8,
            capacity: 8,
            refused: replaced,
        };
        assert_eq!(
            m.observe(Table::LostAlertTracks, at(0)).unwrap().state,
            FillState::Full
        );
        let line = FillChange {
            table: Table::LostAlertTracks,
            state: FillState::Full,
            used: 8,
            capacity: 8,
            refused: 3,
        }
        .line();
        assert_eq!(line, "fill FULL: lost alerting tracks 8/8 (100%) refused=3");
    }

    // A table with no limit reads NO LIMIT, never the largest number, and the same sample still
    // raises the table to full when an entry is refused.
    // REQ: OA-REG-083
    #[test]
    fn a_table_with_no_limit_reads_no_limit_and_still_goes_full_on_a_refusal() {
        let mut monitor = FillMonitor::default();
        let sample = |used, refused| FillSample {
            used,
            capacity: NO_LIMIT,
            refused,
        };
        assert_eq!(monitor.observe(Table::EntryAuditChain, sample(5, 0)), None);
        let change = monitor
            .observe(Table::EntryAuditChain, sample(5, 1))
            .expect("a refusal raises the table");
        assert_eq!(change.state, FillState::Full);
        let line = change.line();
        assert_eq!(
            line,
            "fill FULL: entry audit chain records 5 (NO LIMIT) refused=1"
        );
        assert!(!line.contains("18446744073709551615"));
        let clear = monitor
            .observe(Table::EntryAuditChain, sample(7, 1))
            .expect("the next sample with no new refusal clears it");
        assert_eq!(
            clear.line(),
            "fill clear: entry audit chain records 7 (NO LIMIT) refused=1"
        );
    }
}
