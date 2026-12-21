//! Bounded receipt-time event staging for the regional session. Shell (B1, B3, B7).
//!
//! One receipt-time group is held until a later timestamp or EOF establishes its boundary. The
//! later event is not applied until the previous group is returned, so every consumer sees only
//! the admitted prefix. Older source timestamps are retained for downstream stale-data rules.

use crate::input::{EventKind, NormalizedEvent, RouteTexts, SourceKind};
use oa_track::source_contract::{ReportKind, REPORT_KINDS};

/// Shared critical-event limit for a receipt cutoff. Ground rows are classified by the runtime
/// against live state before they enter the critical-event budget.
pub const MAX_EVENTS_PER_RECEIPT: usize = 256;
/// Hour-profile ceiling for a dense normalized receipt cutoff.
pub const RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT: usize = 8_192;

/// One receipt cutoff's selected-input budget. Adapters transport phase candidates without
/// deciding whether they apply; the runtime classifies them against its live state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CutoffBudget {
    limit: usize,
}

impl CutoffBudget {
    pub fn for_profile(limit: usize) -> Result<Self, SessionError> {
        if matches!(
            limit,
            MAX_EVENTS_PER_RECEIPT | RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT
        ) {
            Ok(Self { limit })
        } else {
            Err(SessionError::ReceiptGroupFull)
        }
    }

    pub fn limit(self) -> usize {
        self.limit
    }
}

/// How many of its critical events each source may have in one cutoff (OA-TRK-451). Every source is
/// guaranteed an equal share of the limit; what the sources under their share leave unused is lent to
/// the sources over it, level by level (max-min fairness), so a source is refused only for demand that
/// no other source can be refused for instead. A cutoff within the limit refuses nothing. The result
/// depends only on the demands, never on the order the events arrived in.
pub fn cutoff_allowance(demand: [usize; 5], limit: usize) -> [usize; 5] {
    max_min_allowance(demand, limit)
}

/// [`cutoff_allowance`] for any number of claimants: the sensors that share what the surveillance
/// source is allowed are divided the same way as the sources share the cutoff (OA-TRK-451).
pub fn max_min_allowance<const N: usize>(demand: [usize; N], limit: usize) -> [usize; N] {
    let mut allowed = [0usize; N];
    let mut open = [true; N];
    let mut left = limit;
    loop {
        let wanting = open.iter().filter(|&&o| o).count();
        if wanting == 0 || left == 0 {
            return allowed;
        }
        let level = left / wanting;
        // Sources that want no more than the level are satisfied and give back what they leave.
        let mut settled = false;
        for ((give, is_open), &want) in allowed.iter_mut().zip(open.iter_mut()).zip(&demand) {
            if *is_open && want <= level {
                left = left.saturating_sub(want);
                *give = want;
                *is_open = false;
                settled = true;
            }
        }
        if !settled {
            // Everyone left wants more than the level: each gets it, and the remainder, less than one
            // place a source, goes to the lowest-numbered sources still open.
            let mut extra = left.saturating_sub(level.saturating_mul(wanting));
            for (give, &is_open) in allowed.iter_mut().zip(&open) {
                if is_open {
                    *give = level.saturating_add(usize::from(extra > 0));
                    extra = extra.saturating_sub(1);
                }
            }
            return allowed;
        }
    }
}

/// Final consumer classification for one cutoff event. Only the runtime can decide whether a
/// phase candidate changes live-track causality.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CutoffClass {
    Measurement,
    Clear,
    NonApplicablePhase,
}

/// Scalar accounting for the runtime's final classification of one receipt cutoff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CutoffAudit {
    pub measurement_events: u64,
    pub clear_events: u64,
    pub non_applicable_phase_events: u64,
    pub non_applicable_phase_audit_retained: u64,
    pub non_applicable_phase_dropped: u64,
}

/// The runtime's single prepared view of a cutoff. Critical events stay in input order; unused
/// budget is available to scalar no-op audit accounting, which never assigns transaction IDs.
pub struct PreparedCutoff {
    receipt_ns: i64,
    source_clock_regressions: u64,
    budget: CutoffBudget,
    retained: Vec<NormalizedEvent>,
    /// The route texts the retained events refer to; set by the caller from its batch.
    route_text: RouteTexts,
    audit: CutoffAudit,
}

impl PreparedCutoff {
    #[cfg(test)]
    pub fn new(receipt_ns: i64, source_clock_regressions: u64, budget: CutoffBudget) -> Self {
        Self::with_buffer(
            receipt_ns,
            source_clock_regressions,
            budget,
            Vec::with_capacity(budget.limit()),
        )
    }

    /// A cutoff over a buffer the caller keeps between cutoffs: emptied here and
    /// reserved up to the budget's limit, so a buffer already that large allocates nothing.
    pub fn with_buffer(
        receipt_ns: i64,
        source_clock_regressions: u64,
        budget: CutoffBudget,
        mut buffer: Vec<NormalizedEvent>,
    ) -> Self {
        buffer.clear();
        buffer.reserve_exact(budget.limit());
        Self {
            receipt_ns,
            source_clock_regressions,
            budget,
            retained: buffer,
            route_text: RouteTexts::new(),
            audit: CutoffAudit::default(),
        }
    }

    /// The cutoff keeps `texts`, which its events refer to, for the batch it makes.
    pub fn with_route_text(mut self, texts: RouteTexts) -> Self {
        self.route_text = texts;
        self
    }

    pub fn push(&mut self, event: NormalizedEvent, class: CutoffClass) -> Result<(), SessionError> {
        match class {
            CutoffClass::Measurement => {
                self.audit.measurement_events = self
                    .audit
                    .measurement_events
                    .checked_add(1)
                    .ok_or(SessionError::EventCountOverflow)?;
            }
            CutoffClass::Clear => {
                self.audit.clear_events = self
                    .audit
                    .clear_events
                    .checked_add(1)
                    .ok_or(SessionError::EventCountOverflow)?;
            }
            CutoffClass::NonApplicablePhase => {
                self.audit.non_applicable_phase_events = self
                    .audit
                    .non_applicable_phase_events
                    .checked_add(1)
                    .ok_or(SessionError::EventCountOverflow)?;
                return Ok(());
            }
        }
        self.push_critical(event)
    }

    pub fn push_other_critical(&mut self, event: NormalizedEvent) -> Result<(), SessionError> {
        self.push_critical(event)
    }

    fn push_critical(&mut self, event: NormalizedEvent) -> Result<(), SessionError> {
        if self.retained.len() >= self.budget.limit() {
            return Err(SessionError::ReceiptGroupFull);
        }
        self.retained.push(event);
        Ok(())
    }

    pub fn finalize_audit(&mut self) -> Result<(), SessionError> {
        let unused = self
            .budget
            .limit()
            .checked_sub(self.retained.len())
            .ok_or(SessionError::ReceiptGroupFull)?;
        self.audit.non_applicable_phase_audit_retained = self
            .audit
            .non_applicable_phase_events
            .min(u64::try_from(unused).map_err(|_| SessionError::EventCountOverflow)?);
        self.audit.non_applicable_phase_dropped = self
            .audit
            .non_applicable_phase_events
            .checked_sub(self.audit.non_applicable_phase_audit_retained)
            .ok_or(SessionError::EventCountOverflow)?;
        Ok(())
    }

    pub fn retained(&self) -> &[NormalizedEvent] {
        &self.retained
    }

    pub fn audit(&self) -> CutoffAudit {
        self.audit
    }

    pub fn into_batch(self) -> ReceiptBatch {
        ReceiptBatch {
            receipt_ns: self.receipt_ns,
            source_clock_regressions: self.source_clock_regressions,
            events: self.retained,
            route_text: self.route_text,
        }
    }
}

pub fn is_phase_candidate(event: &NormalizedEvent) -> bool {
    matches!(event.kind, EventKind::Ground | EventKind::GroundUnknown)
}

/// Maximum normalized input events accepted by one invocation.
pub const MAX_SESSION_EVENTS: usize = 100_000;
/// Versioned offline full-day cursor bound. Callers must still account for every source row and
/// stop on this refusal; this is not a parser or archive-size allowance.
pub const MAX_RECORDED_PROFILE_EVENTS: usize = 10_000_000;

/// The share of a cursor's total of events that each source is guaranteed whatever the others send,
/// as a divisor: a hundredth. A source over its share is admitted only while the unused shares of
/// all the others stay free (OA-TRK-451). Ours: the five sources are not equal in size (one
/// surveillance feed is the bulk of an hour), so the lent part is large and the guarantee small;
/// a hundredth of the 100,000 default is 1,000 events, of the recorded profile 100,000, and a
/// source that has the cursor to itself can still take 96 in every hundred. A larger share breaks a
/// single-source input that is meant to reach the cap (the recorded-hour test of 8,193 events on a
/// cap of 10,000).
pub const SOURCE_SHARE_DIVISOR: u64 = 100;

/// Staged, same-receipt event group. A7.2: cold shell struct; not subsystem state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceiptBatch {
    pub receipt_ns: i64,
    /// Older source stamps are handed downstream; this count does not refuse those events.
    pub source_clock_regressions: u64,
    pub events: Vec<NormalizedEvent>,
    /// The route texts of the events (a filed route's text, an active cursor's fix), which they
    /// refer to by [`RouteTextRef`]. Empty for a batch with none.
    pub route_text: RouteTexts,
}

/// Input accounting only. A7.2: cold shell struct; does not claim subsystem output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameEvidence {
    pub receipt_ns: i64,
    pub input_events: u16,
    pub source_events: [u16; 5],
    pub source_clock_regressions: u64,
}

/// Errors found while admitting a normalized prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionError {
    CursorClosed,
    InvalidTime,
    SealedTimestamp,
    ReceiptRegression,
    EqualTimeOrderRegression,
    SequenceRegression,
    ReceiptGroupFull,
    EventCountOverflow,
    SessionFull,
    /// A source is over its share of the session total (OA-TRK-451): this event alone is refused,
    /// the cursor is unchanged and the others go on.
    SourceShareFull,
    NoPendingGroup,
    /// A filed-route or active-cursor event whose text is not in the store it was pushed with: it
    /// was parsed with no store, or names a place past the end of the one given.
    RouteTextMissing,
}

/// Bounded cursor over one strictly receipt-ordered normalized timeline. A7.2: cold shell struct.
pub struct SessionCursor {
    pending: Vec<NormalizedEvent>,
    /// The route texts of `pending`, handed to the batch that closes the group.
    pending_texts: RouteTexts,
    receipt_ns: Option<i64>,
    prior_receipt_ns: Option<i64>,
    prior_source_ns: [Option<i64>; 5],
    prior_sequence: [Option<u64>; 5],
    source_clock_regressions: u64,
    total_events: u64,
    /// The most events one offline input may hold; none for a continuous session, whose total is
    /// a u64 count with no cap (row w2-66).
    max_events: Option<u64>,
    /// Events admitted from each source, and refused for the share of the others (OA-TRK-451).
    source_totals: [u64; 5],
    source_refused: [u64; 5],
    /// The same for each account, surveillance divided by sensor ([`ACCOUNTS`]).
    account_totals: [u64; ACCOUNTS],
    account_refused: [u64; ACCOUNTS],
    budget: CutoffBudget,
    closed: bool,
}

/// Constructs the bounded shell cursor; allocation occurs at initialization (RULESET C6).
pub fn session_cursor_new() -> SessionCursor {
    let budget = CutoffBudget {
        limit: MAX_EVENTS_PER_RECEIPT,
    };
    SessionCursor {
        pending: Vec::with_capacity(budget.limit()),
        pending_texts: RouteTexts::new(),
        receipt_ns: None,
        prior_receipt_ns: None,
        prior_source_ns: [None; 5],
        prior_sequence: [None; 5],
        source_clock_regressions: 0,
        total_events: 0,
        max_events: Some(MAX_SESSION_EVENTS as u64),
        source_totals: [0; 5],
        source_refused: [0; 5],
        account_totals: [0; ACCOUNTS],
        account_refused: [0; ACCOUNTS],
        budget,
        closed: false,
    }
}

/// Constructs a bounded streaming cursor for an explicitly selected offline profile. This legacy
/// constructor retains the default per-receipt cap.
pub fn session_cursor_new_with_limit(max_events: usize) -> Result<SessionCursor, SessionError> {
    session_cursor_new_with_profile_limits(max_events, MAX_EVENTS_PER_RECEIPT)
}

/// Constructs a bounded cursor with explicit total-event and receipt-group budgets. The larger
/// receipt-group limit is reserved for the recorded-hour profile; ordinary profiles keep 256.
pub fn session_cursor_new_with_profile_limits(
    max_events: usize,
    max_events_per_receipt: usize,
) -> Result<SessionCursor, SessionError> {
    let budget = CutoffBudget::for_profile(max_events_per_receipt)?;
    session_cursor_new_with_budget(max_events, budget)
}

pub fn session_cursor_new_with_budget(
    max_events: usize,
    budget: CutoffBudget,
) -> Result<SessionCursor, SessionError> {
    if max_events == 0 || max_events > MAX_RECORDED_PROFILE_EVENTS {
        return Err(SessionError::SessionFull);
    }
    Ok(SessionCursor {
        pending: Vec::with_capacity(budget.limit()),
        pending_texts: RouteTexts::new(),
        receipt_ns: None,
        prior_receipt_ns: None,
        prior_source_ns: [None; 5],
        prior_sequence: [None; 5],
        source_clock_regressions: 0,
        total_events: 0,
        max_events: Some(max_events as u64),
        source_totals: [0; 5],
        source_refused: [0; 5],
        account_totals: [0; ACCOUNTS],
        account_refused: [0; ACCOUNTS],
        budget,
        closed: false,
    })
}

/// A cursor for a session that runs until it is stopped (row w2-66): the count of events is a u64
/// with no cap, and `push_event` refuses only if that count would wrap, which at a million events
/// a second is after 584,000 years. The bounds of an offline input (`MAX_SESSION_EVENTS`,
/// `MAX_RECORDED_PROFILE_EVENTS`) are limits on a file, and this cursor is not given one.
pub fn session_cursor_new_continuous(budget: CutoffBudget) -> SessionCursor {
    SessionCursor {
        pending: Vec::with_capacity(budget.limit()),
        pending_texts: RouteTexts::new(),
        receipt_ns: None,
        prior_receipt_ns: None,
        prior_source_ns: [None; 5],
        prior_sequence: [None; 5],
        source_clock_regressions: 0,
        total_events: 0,
        max_events: None,
        source_totals: [0; 5],
        source_refused: [0; 5],
        account_totals: [0; ACCOUNTS],
        account_refused: [0; ACCOUNTS],
        budget,
        closed: false,
    }
}

/// Returns the number of events admitted to this cursor.
pub fn session_total_events(cursor: &SessionCursor) -> u64 {
    cursor.total_events
}

/// Events admitted from each source, in the order of [`source_index`].
pub fn session_source_events(cursor: &SessionCursor) -> [u64; 5] {
    cursor.source_totals
}

/// Events each source had refused because they would have taken the guaranteed share of the other
/// sources (counted apart from the refusal at the whole total), in the order of [`source_index`].
pub fn session_source_refused(cursor: &SessionCursor) -> [u64; 5] {
    cursor.source_refused
}

/// Events each of the surveillance source's sensors had admitted, in [`ReportKind::index`] order.
pub fn session_sensor_events(cursor: &SessionCursor) -> [u64; REPORT_KINDS] {
    let mut out = [0; REPORT_KINDS];
    for (slot, &c) in out.iter_mut().zip(&cursor.account_totals) {
        *slot = c;
    }
    out
}

/// Events each of the surveillance source's sensors had refused for the guaranteed share of the
/// others (included in [`session_source_refused`] for surveillance), in [`ReportKind::index`] order.
pub fn session_sensor_refused(cursor: &SessionCursor) -> [u64; REPORT_KINDS] {
    let mut out = [0; REPORT_KINDS];
    for (slot, &c) in out.iter_mut().zip(&cursor.account_refused) {
        *slot = c;
    }
    out
}

/// What account `ix` is guaranteed of a cursor's total `max`: a hundredth for flight, route, weather
/// and adaptation, and for the surveillance source a hundredth in all, divided equally among its
/// [`REPORT_KINDS`] sensors, the remainder one each to the first of them (so the guarantee of the
/// source is what it was, and each sensor has its own part of it).
fn account_share(ix: usize, max: u64) -> u64 {
    let share = max / SOURCE_SHARE_DIVISOR;
    if ix < REPORT_KINDS {
        // The hundredth whole: the remainder of the division goes to the first sensors.
        let sensors = REPORT_KINDS as u64;
        share / sensors + u64::from((ix as u64) < share % sensors)
    } else {
        share
    }
}

/// Whether account `ix` may add an event to a cursor holding `total` events of which `counts` are
/// each account's, under the cap `max`: it may while it is under its guaranteed share, and over it
/// only while the share the other accounts (the other sensors of surveillance among them) have not
/// used is still free.
fn within_source_share(total: u64, counts: &[u64; ACCOUNTS], ix: usize, max: u64) -> bool {
    let own = counts.get(ix).copied().unwrap_or(0);
    if own < account_share(ix, max) {
        return true;
    }
    let reserved: u64 = counts
        .iter()
        .enumerate()
        .filter(|&(j, _)| j != ix)
        .map(|(j, &c)| account_share(j, max).saturating_sub(c))
        .sum();
    total.saturating_add(reserved) < max
}

/// The sensor of a surveillance event's report (OA-TRK-463): the sensor of the kind of source a
/// position report came from. Any other surveillance event (ground, feed state, emergency status)
/// carries no kind and counts as direct ADS-B's. `None` for an event of another source.
pub fn event_sensor(event: &NormalizedEvent) -> Option<u16> {
    if event.source != SourceKind::Surveillance {
        return None;
    }
    Some(sensor_kind_of(event).sensor())
}

/// The kind of source of a surveillance event (see [`event_sensor`]).
pub fn sensor_kind_of(event: &NormalizedEvent) -> ReportKind {
    match event.kind {
        EventKind::Position { accuracy, .. } => accuracy.kind,
        _ => ReportKind::Direct,
    }
}

/// Places in the table of accounts a cursor's total is shared by: the six sensors of the
/// surveillance source first (by [`ReportKind::index`]), then flight, route, weather, adaptation.
const ACCOUNTS: usize = REPORT_KINDS + 4;

/// The account of an event: its sensor for surveillance, its source for the others.
fn account_of(event: &NormalizedEvent) -> usize {
    match event.source {
        SourceKind::Surveillance => sensor_kind_of(event).index(),
        SourceKind::Flight => REPORT_KINDS,
        SourceKind::Route => REPORT_KINDS + 1,
        SourceKind::Weather => REPORT_KINDS + 2,
        SourceKind::Adaptation => REPORT_KINDS + 3,
    }
}

/// The place of a source in the five-wide per-source tables.
pub fn source_index(source: SourceKind) -> usize {
    match source {
        SourceKind::Surveillance => 0,
        SourceKind::Flight => 1,
        SourceKind::Route => 2,
        SourceKind::Weather => 3,
        SourceKind::Adaptation => 4,
    }
}

fn compact_profile_batch(
    events: Vec<NormalizedEvent>,
    budget: CutoffBudget,
) -> Vec<NormalizedEvent> {
    if budget.limit() == RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT {
        events.into_boxed_slice().into_vec()
    } else {
        events
    }
}

/// Admits one normalized event and closes the prior receipt group when the timestamp advances.
/// The incoming event remains pending and is not part of the returned batch.
pub fn push_event(
    cursor: &mut SessionCursor,
    event: NormalizedEvent,
) -> Result<Option<ReceiptBatch>, SessionError> {
    push_event_with_text(cursor, event, &RouteTexts::new())
}

/// [`push_event`] for an event that may carry route text: the text its reference names in `texts`
/// is copied into the group's own store, and the event's reference is set to the copy. An event of
/// a filed route or an active cursor whose text `texts` does not hold is refused with
/// [`SessionError::RouteTextMissing`], the cursor unchanged.
pub fn push_event_with_text(
    cursor: &mut SessionCursor,
    event: NormalizedEvent,
    texts: &RouteTexts,
) -> Result<Option<ReceiptBatch>, SessionError> {
    let mut event = event;
    let text = match &event.kind {
        EventKind::FiledRoute { text, .. } => Some(*text),
        EventKind::ActiveCursor { fix, .. } => Some(*fix),
        _ => None,
    };
    let text = match text {
        Some(reference) => Some(texts.get(reference).ok_or(SessionError::RouteTextMissing)?),
        None => None,
    };
    if cursor.closed {
        return Err(SessionError::CursorClosed);
    }
    if event.receipt_ns < 0
        || event.input_receipt_ns < 0
        || event.source_ns < 0
        || event.input_receipt_ns > event.receipt_ns
        || event.source_ns > event.input_receipt_ns
    {
        return Err(SessionError::InvalidTime);
    }
    if oa_sealed::in_sealed_window(event.source_ns)
        || oa_sealed::in_sealed_window(event.receipt_ns)
        || oa_sealed::in_sealed_window(event.input_receipt_ns)
    {
        return Err(SessionError::SealedTimestamp);
    }
    if cursor
        .prior_receipt_ns
        .is_some_and(|prior| event.receipt_ns < prior)
    {
        return Err(SessionError::ReceiptRegression);
    }
    if cursor
        .max_events
        .is_some_and(|max| cursor.total_events >= max)
    {
        return Err(SessionError::SessionFull);
    }
    let source_ix = source_index(event.source);
    let account_ix = account_of(&event);
    if let Some(max) = cursor.max_events {
        if !within_source_share(cursor.total_events, &cursor.account_totals, account_ix, max) {
            if let Some(refused) = cursor.source_refused.get_mut(source_ix) {
                *refused = refused.saturating_add(1);
            }
            if let Some(refused) = cursor.account_refused.get_mut(account_ix) {
                *refused = refused.saturating_add(1);
            }
            return Err(SessionError::SourceShareFull);
        }
    }
    let previous_source_ns = cursor.prior_source_ns.get(source_ix).copied().flatten();
    let previous_sequence = cursor.prior_sequence.get(source_ix).copied().flatten();
    let source_regressed = previous_source_ns.is_some_and(|prior| event.source_ns < prior);
    if previous_sequence.is_some_and(|prior| event.sequence <= prior) {
        return Err(SessionError::SequenceRegression);
    }
    if cursor.receipt_ns == Some(event.receipt_ns)
        && cursor
            .pending
            .last()
            .is_some_and(|prior| event.source < prior.source)
    {
        return Err(SessionError::EqualTimeOrderRegression);
    }
    let Some(prior_source_slot) = cursor.prior_source_ns.get_mut(source_ix) else {
        return Err(SessionError::EventCountOverflow);
    };
    let Some(prior_sequence_slot) = cursor.prior_sequence.get_mut(source_ix) else {
        return Err(SessionError::EventCountOverflow);
    };

    let next_total = cursor
        .total_events
        .checked_add(1)
        .ok_or(SessionError::EventCountOverflow)?;
    let same_receipt = cursor.receipt_ns == Some(event.receipt_ns);
    let regression_base = if same_receipt {
        cursor.source_clock_regressions
    } else {
        0
    };
    let next_regressions = if source_regressed {
        Some(
            regression_base
                .checked_add(1)
                .ok_or(SessionError::EventCountOverflow)?,
        )
    } else {
        Some(regression_base)
    };

    let completed = match cursor.receipt_ns {
        Some(current) if event.receipt_ns > current => {
            let events = core::mem::replace(
                &mut cursor.pending,
                Vec::with_capacity(cursor.budget.limit()),
            );
            let events = compact_profile_batch(events, cursor.budget);
            let source_clock_regressions = cursor.source_clock_regressions;
            cursor.source_clock_regressions = 0;
            Some(ReceiptBatch {
                receipt_ns: current,
                source_clock_regressions,
                events,
                route_text: core::mem::take(&mut cursor.pending_texts),
            })
        }
        Some(current) if event.receipt_ns < current => return Err(SessionError::ReceiptRegression),
        _ => None,
    };

    if let Some(bytes) = text {
        let kept = cursor
            .pending_texts
            .push(bytes)
            .map_err(|_| SessionError::EventCountOverflow)?;
        match &mut event.kind {
            EventKind::FiledRoute { text, .. } => *text = kept,
            EventKind::ActiveCursor { fix, .. } => *fix = kept,
            _ => {}
        }
    }
    cursor.pending.push(event);
    cursor.receipt_ns = Some(event.receipt_ns);
    cursor.prior_receipt_ns = Some(event.receipt_ns);
    *prior_source_slot = Some(event.source_ns);
    *prior_sequence_slot = Some(event.sequence);
    cursor.source_clock_regressions = next_regressions.ok_or(SessionError::EventCountOverflow)?;
    cursor.total_events = next_total;
    if let Some(count) = cursor.source_totals.get_mut(source_ix) {
        *count = count.saturating_add(1);
    }
    if let Some(count) = cursor.account_totals.get_mut(account_ix) {
        *count = count.saturating_add(1);
    }
    Ok(completed)
}

/// Closes the final group at EOF. Repeated calls after EOF return `Ok(None)`.
pub fn flush_receipt_group(
    cursor: &mut SessionCursor,
) -> Result<Option<ReceiptBatch>, SessionError> {
    if cursor.pending.is_empty() {
        cursor.closed = true;
        return Ok(None);
    }
    let Some(receipt_ns) = cursor.receipt_ns else {
        return Err(SessionError::NoPendingGroup);
    };
    let events = core::mem::replace(
        &mut cursor.pending,
        Vec::with_capacity(cursor.budget.limit()),
    );
    let events = compact_profile_batch(events, cursor.budget);
    cursor.receipt_ns = None;
    let source_clock_regressions = cursor.source_clock_regressions;
    cursor.source_clock_regressions = 0;
    cursor.closed = true;
    Ok(Some(ReceiptBatch {
        receipt_ns,
        source_clock_regressions,
        events,
        route_text: core::mem::take(&mut cursor.pending_texts),
    }))
}

/// Summarizes a batch as input accounting only; it does not claim tracking, flight, alert or
/// display output. This public input-only helper does not execute the subsystem bridge.
pub fn summarize_input_batch(batch: &ReceiptBatch) -> Result<FrameEvidence, SessionError> {
    summarize_input_batch_with_limit(batch, MAX_EVENTS_PER_RECEIPT)
}

/// Summarizes raw input rows using the selected profile. Semantic cutoff admission happens at
/// the runtime after phase applicability is classified against live state; this helper only
/// validates the profile and the fixed-width evidence representation.
pub fn summarize_input_batch_with_limit(
    batch: &ReceiptBatch,
    max_events_per_receipt: usize,
) -> Result<FrameEvidence, SessionError> {
    let budget = CutoffBudget::for_profile(max_events_per_receipt)?;
    summarize_input_batch_with_budget(batch, budget)
}

pub fn summarize_input_batch_with_budget(
    batch: &ReceiptBatch,
    _budget: CutoffBudget,
) -> Result<FrameEvidence, SessionError> {
    let mut counts = [0u16; 5];
    for event in &batch.events {
        let ix = source_index(event.source);
        let Some(slot) = counts.get_mut(ix) else {
            return Err(SessionError::EventCountOverflow);
        };
        *slot = slot
            .checked_add(1)
            .ok_or(SessionError::EventCountOverflow)?;
    }
    let input_events =
        u16::try_from(batch.events.len()).map_err(|_| SessionError::EventCountOverflow)?;
    Ok(FrameEvidence {
        receipt_ns: batch.receipt_ns,
        input_events,
        source_events: counts,
        source_clock_regressions: batch.source_clock_regressions,
    })
}

#[cfg(test)]
mod profile_limit_tests {
    // Derivation: limit 256, five sources, a guaranteed share of 51 each (256 / 5, with a remainder of
    // 1). A flood of 10,000 against four sources of 1 leaves 252 for the flood. Two floods share the
    // 253 left level by level, 126 each and the odd place to the first. Five floods get 51 each and
    // the odd place to the first. Nothing is refused at or under the limit.
    // REQ: OA-TRK-451
    #[test]
    fn the_cutoff_allowance_guarantees_a_share_and_lends_the_rest() {
        use super::cutoff_allowance as a;
        assert_eq!(a([100, 50, 0, 0, 6], 256), [100, 50, 0, 0, 6]);
        assert_eq!(a([256, 0, 0, 0, 0], 256), [256, 0, 0, 0, 0]);
        assert_eq!(a([257, 0, 0, 0, 0], 256), [256, 0, 0, 0, 0]);
        assert_eq!(a([10_000, 1, 1, 1, 1], 256), [252, 1, 1, 1, 1]);
        assert_eq!(a([1, 10_000, 1, 1, 1], 256), [1, 252, 1, 1, 1]);
        assert_eq!(a([10_000, 10_000, 1, 1, 1], 256), [127, 126, 1, 1, 1]);
        assert_eq!(a([1_000; 5], 256), [52, 51, 51, 51, 51]);
        assert_eq!(a([51, 51, 51, 51, 52], 256), [51, 51, 51, 51, 52]);
        assert_eq!(a([60, 60, 60, 60, 60], 256), [52, 51, 51, 51, 51]);
        assert_eq!(a([5_000, 40, 0, 0, 0], 8_192), [5_000, 40, 0, 0, 0]);
        assert_eq!(a([20_000, 40, 0, 0, 0], 8_192), [8_152, 40, 0, 0, 0]);
        assert_eq!(a([9, 9, 9, 9, 9], 0), [0; 5]);
    }

    // The properties over many demands: never more than the limit in all, never more than a source
    // asked for, a source within its share is never refused, and a cutoff that does not fill the
    // limit is taken whole, one that does fills it exactly.
    // REQ: OA-TRK-451
    #[test]
    fn the_cutoff_allowance_holds_its_properties_over_many_demands() {
        let mut x = 0x9E37_79B9_7F4A_7C15_u64;
        for _ in 0..20_000 {
            let mut demand = [0usize; 5];
            for d in &mut demand {
                x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                *d = match (x >> 60) % 3 {
                    0 => 0,
                    1 => ((x >> 33) % 120) as usize,
                    _ => ((x >> 33) % 20_000) as usize,
                };
            }
            for limit in [256usize, 8_192] {
                let got = super::cutoff_allowance(demand, limit);
                let total: usize = demand.iter().sum();
                assert!(got.iter().sum::<usize>() <= limit);
                assert_eq!(got.iter().sum::<usize>(), total.min(limit));
                for (&g, &d) in got.iter().zip(&demand) {
                    assert!(g <= d);
                    if d <= limit / 5 {
                        assert_eq!(g, d, "{demand:?} {limit}");
                    }
                }
            }
        }
    }

    use super::{
        flush_receipt_group, push_event, session_cursor_new, session_cursor_new_with_limit,
        session_cursor_new_with_profile_limits, session_total_events, SessionError,
        MAX_EVENTS_PER_RECEIPT, MAX_RECORDED_PROFILE_EVENTS, RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT,
    };
    use crate::input::{EventKind, Identity, NormalizedEvent, SourceKind};
    use oa_track::source_contract::ReportKind;

    fn same_receipt_event(sequence: u64) -> NormalizedEvent {
        event_at(sequence, 1_800_000_000_000_000_000)
    }

    fn event_at(sequence: u64, receipt_ns: i64) -> NormalizedEvent {
        NormalizedEvent {
            receipt_ns,
            input_receipt_ns: receipt_ns,
            source_ns: receipt_ns,
            sequence,
            source_message_id: None,
            source: SourceKind::Surveillance,
            identity: Identity {
                flight_gufi: 0,
                aircraft_address: 0xabc123,
            },
            centre: *b"ZAU1",
            kind: EventKind::Position {
                latitude_e7: 410_000_000,
                longitude_e7: -870_000_000,
                altitude_ft: Some(10_000),
                east_mmps: 0,
                north_mmps: 0,
                vertical_rate_fpm: None,
                track_callsign: None,
                accuracy: crate::input::PositionAccuracy::FIXED_10M,
                squawk: None,
            },
        }
    }

    // Kills bypassing the raw receipt through an issue cutoff outside the sealed span.
    // REQ: OA-REG-013, OA-SEAL-014
    #[test]
    fn raw_receipt_inside_public_sealed_window_refuses_before_issue_cutoff(
    ) -> Result<(), &'static str> {
        let second_ns = 1_000_000_000i64;
        let candidate = oa_sealed::sealed_windows().iter().find_map(|window| {
            let input_receipt_ns = window.to_ns.checked_sub(1)?;
            let source_ns = window.from_ns.checked_sub(1)?;
            let issue_receipt_ns = input_receipt_ns
                .checked_add(second_ns - 1)?
                .checked_div(second_ns)?
                .checked_mul(second_ns)?;
            (source_ns >= 0
                && oa_sealed::in_sealed_window(input_receipt_ns)
                && !oa_sealed::in_sealed_window(source_ns)
                && !oa_sealed::in_sealed_window(issue_receipt_ns))
            .then_some((source_ns, input_receipt_ns, issue_receipt_ns))
        });
        let (source_ns, input_receipt_ns, issue_receipt_ns) =
            candidate.ok_or("public sealed list has no raw/issue boundary fixture")?;
        let mut event = event_at(1, issue_receipt_ns);
        event.input_receipt_ns = input_receipt_ns;
        event.source_ns = source_ns;
        let mut cursor = session_cursor_new();
        assert_eq!(
            push_event(&mut cursor, event),
            Err(SessionError::SealedTimestamp)
        );
        assert_eq!(session_total_events(&cursor), 0);
        Ok(())
    }

    #[test]
    fn offline_cursor_accepts_declared_cap_and_refuses_out_of_range_caps() {
        assert!(session_cursor_new_with_limit(MAX_RECORDED_PROFILE_EVENTS).is_ok());
        assert!(matches!(
            session_cursor_new_with_limit(0),
            Err(SessionError::SessionFull)
        ));
        assert!(matches!(
            session_cursor_new_with_limit(MAX_RECORDED_PROFILE_EVENTS + 1),
            Err(SessionError::SessionFull)
        ));
    }

    #[test]
    fn cursor_transports_dense_cutoffs_to_the_runtime_budget_owner() -> Result<(), String> {
        let mut ordinary = session_cursor_new_with_limit(10_000)
            .map_err(|error| format!("ordinary cursor limit is valid: {error:?}"))?;
        for sequence in 1..=MAX_EVENTS_PER_RECEIPT as u64 + 1 {
            push_event(&mut ordinary, same_receipt_event(sequence)).map_err(|error| {
                format!(
                    "ordinary cursor transports the group for runtime classification: {error:?}"
                )
            })?;
        }
        let ordinary_batch = flush_receipt_group(&mut ordinary)
            .map_err(|error| format!("ordinary group closes: {error:?}"))?
            .ok_or("ordinary group is retained")?;
        assert_eq!(ordinary_batch.events.len(), MAX_EVENTS_PER_RECEIPT + 1);

        let mut hour =
            session_cursor_new_with_profile_limits(10_000, RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT)
                .map_err(|error| format!("recorded-hour cursor limit is valid: {error:?}"))?;
        for sequence in 1..=RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT as u64 + 1 {
            push_event(&mut hour, same_receipt_event(sequence)).map_err(|error| {
                format!("recorded-hour cursor transports the group for runtime classification: {error:?}")
            })?;
        }
        let hour_batch = flush_receipt_group(&mut hour)
            .map_err(|error| format!("recorded-hour group closes: {error:?}"))?
            .ok_or("recorded-hour group is retained")?;
        assert_eq!(
            hour_batch.events.len(),
            RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT + 1
        );
        assert!(matches!(
            session_cursor_new_with_profile_limits(
                10_000,
                RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT + 1
            ),
            Err(SessionError::ReceiptGroupFull)
        ));
        assert!(matches!(
            session_cursor_new_with_profile_limits(10_000, 512),
            Err(SessionError::ReceiptGroupFull)
        ));

        let dense_batch = super::ReceiptBatch {
            route_text: Default::default(),
            receipt_ns: 1_800_000_000_000_000_000,
            source_clock_regressions: 0,
            events: (1..=MAX_EVENTS_PER_RECEIPT + 1)
                .map(|sequence| same_receipt_event(sequence as u64))
                .collect(),
        };
        // Mutation killed: restoring the input-only semantic receipt cap rejects candidates
        // before the runtime can classify non-applicable phase rows.
        assert_eq!(
            super::summarize_input_batch(&dense_batch)
                .map_err(|error| format!(
                    "raw receipt evidence fits its representation: {error:?}"
                ))?
                .input_events,
            u16::try_from(dense_batch.events.len())
                .map_err(|error| format!("test input count fits u16: {error}"))?
        );
        assert_eq!(
            super::summarize_input_batch_with_limit(
                &dense_batch,
                RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT
            )
            .map_err(|error| format!("recorded-hour batch fits its declared event cap: {error:?}"))?
            .input_events,
            u16::try_from(MAX_EVENTS_PER_RECEIPT + 1)
                .map_err(|error| format!("test input count fits u16: {error}"))?
        );
        Ok(())
    }

    // A step's event buffer is kept and reused: a buffer the size of the budget is emptied and
    // handed on without a new allocation, a smaller or empty one is grown to it, and the group
    // still refuses the event past the budget (OA-REG-018, buffer sizing as OA-REG-061).
    // REQ: OA-REG-018, OA-REG-064
    #[test]
    fn a_kept_cutoff_buffer_is_reused_emptied_and_still_bounded() -> Result<(), String> {
        let budget = super::CutoffBudget::for_profile(MAX_EVENTS_PER_RECEIPT)
            .map_err(|error| format!("declared profile budget is valid: {error:?}"))?;
        let mut first = super::PreparedCutoff::new(1, 0, budget);
        first
            .push_other_critical(same_receipt_event(1))
            .map_err(|error| format!("first event fits: {error:?}"))?;
        let kept = first.into_batch().events;
        let (at, capacity) = (kept.as_ptr(), kept.capacity());
        assert!(capacity >= budget.limit());
        let mut second = super::PreparedCutoff::with_buffer(2, 0, budget, kept);
        assert!(second.retained().is_empty());
        assert_eq!(
            (second.retained().as_ptr(), second.retained.capacity()),
            (at, capacity)
        );
        for sequence in 0..budget.limit() as u64 {
            second
                .push_other_critical(same_receipt_event(sequence))
                .map_err(|error| format!("event within budget: {error:?}"))?;
        }
        assert_eq!(second.retained.as_ptr(), at);
        assert_eq!(
            second.push_other_critical(same_receipt_event(0)),
            Err(super::SessionError::ReceiptGroupFull)
        );
        let grown = super::PreparedCutoff::with_buffer(3, 0, budget, Vec::new());
        assert!(grown.retained.capacity() >= budget.limit());
        Ok(())
    }

    // Mutation killed: charging NON_APPLICABLE_PHASE against the shared cutoff budget.
    #[test]
    fn prepared_cutoff_keeps_safety_items_after_more_than_one_budget_of_noops() -> Result<(), String>
    {
        let budget = super::CutoffBudget::for_profile(MAX_EVENTS_PER_RECEIPT)
            .map_err(|error| format!("declared profile budget is valid: {error:?}"))?;
        let mut prepared = super::PreparedCutoff::new(1, 0, budget);
        for sequence in 1..=budget.limit() * 2 {
            let mut candidate = same_receipt_event(sequence as u64);
            candidate.kind = EventKind::GroundUnknown;
            prepared
                .push(candidate, super::CutoffClass::NonApplicablePhase)
                .map_err(|error| format!("no-op phase work remains countable: {error:?}"))?;
        }
        for sequence in 1..=budget.limit() {
            prepared
                .push(
                    same_receipt_event(sequence as u64),
                    super::CutoffClass::Measurement,
                )
                .map_err(|error| format!("measurement retains its budget slot: {error:?}"))?;
        }
        prepared
            .finalize_audit()
            .map_err(|error| format!("scalar audit fills unused budget: {error:?}"))?;
        let audit = prepared.audit();
        let unused_budget = budget.limit() - prepared.retained().len();
        assert_eq!(prepared.retained().len(), budget.limit());
        assert_eq!(
            audit.non_applicable_phase_events,
            u64::try_from(budget.limit() * 2).map_err(|error| format!("bounded count: {error}"))?
        );
        assert_eq!(
            audit.non_applicable_phase_audit_retained,
            u64::try_from(unused_budget).map_err(|error| format!("unused budget: {error}"))?
        );
        assert_eq!(
            audit.non_applicable_phase_dropped,
            audit.non_applicable_phase_events
        );
        Ok(())
    }

    #[test]
    fn unused_budget_records_noop_audit_capacity_without_retaining_rows() -> Result<(), String> {
        let budget = super::CutoffBudget::for_profile(MAX_EVENTS_PER_RECEIPT)
            .map_err(|error| format!("declared profile budget is valid: {error:?}"))?;
        let mut prepared = super::PreparedCutoff::new(1, 0, budget);
        let source_only_candidates = budget.limit() * 2;
        for sequence in 1..=source_only_candidates {
            let mut candidate = same_receipt_event(sequence as u64);
            candidate.kind = EventKind::GroundUnknown;
            prepared
                .push(candidate, super::CutoffClass::NonApplicablePhase)
                .map_err(|error| format!("non-applicable candidates are counted: {error:?}"))?;
        }
        prepared
            .finalize_audit()
            .map_err(|error| format!("available audit budget is assigned: {error:?}"))?;
        let audit = prepared.audit();
        assert!(prepared.retained().is_empty());
        assert_eq!(
            audit.non_applicable_phase_events,
            u64::try_from(source_only_candidates)
                .map_err(|error| format!("bounded count: {error}"))?
        );
        assert_eq!(
            audit.non_applicable_phase_audit_retained,
            u64::try_from(budget.limit() - prepared.retained().len())
                .map_err(|error| format!("bounded count: {error}"))?
        );
        assert_eq!(
            audit.non_applicable_phase_dropped,
            audit.non_applicable_phase_events - audit.non_applicable_phase_audit_retained
        );
        Ok(())
    }

    #[test]
    fn phase_candidates_refuse_when_frame_evidence_count_exceeds_u16() {
        let receipt_ns = 1_800_000_000_000_000_000;
        let events = (1..=u64::from(u16::MAX) + 1)
            .map(|sequence| {
                let mut event = same_receipt_event(sequence);
                event.kind = EventKind::GroundUnknown;
                event
            })
            .collect();
        let batch = super::ReceiptBatch {
            route_text: Default::default(),
            receipt_ns,
            source_clock_regressions: 0,
            events,
        };
        assert_eq!(
            super::summarize_input_batch_with_limit(&batch, RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT),
            Err(SessionError::EventCountOverflow)
        );
    }

    #[test]
    fn recorded_hour_batches_compact_at_rollover_and_eof_then_refill() -> Result<(), String> {
        let start = 1_800_000_000_000_000_000;
        let second = 1_000_000_000;
        let mut hour =
            session_cursor_new_with_profile_limits(32, RECORDED_HOUR_MAX_EVENTS_PER_RECEIPT)
                .map_err(|error| format!("recorded-hour cursor limit is valid: {error:?}"))?;
        assert!(push_event(&mut hour, event_at(1, start))
            .map_err(|error| format!("first event is admitted: {error:?}"))?
            .is_none());
        assert!(push_event(&mut hour, event_at(2, start))
            .map_err(|error| format!("same-receipt event is admitted: {error:?}"))?
            .is_none());
        let first = push_event(&mut hour, event_at(3, start + second))
            .map_err(|error| format!("receipt rollover succeeds: {error:?}"))?
            .ok_or("rollover flushes the first batch")?;
        assert_eq!(first.events.capacity(), first.events.len());
        assert_eq!(
            first
                .events
                .iter()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            vec![1, 2]
        );

        assert!(push_event(&mut hour, event_at(4, start + second))
            .map_err(|error| format!("same-receipt event is admitted: {error:?}"))?
            .is_none());
        let second_batch = push_event(&mut hour, event_at(5, start + 2 * second))
            .map_err(|error| format!("receipt rollover succeeds: {error:?}"))?
            .ok_or("rollover flushes the second batch")?;
        assert_eq!(second_batch.events.capacity(), second_batch.events.len());
        assert_eq!(
            second_batch
                .events
                .iter()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            vec![3, 4]
        );

        assert!(push_event(&mut hour, event_at(6, start + 2 * second))
            .map_err(|error| format!("same-receipt event is admitted: {error:?}"))?
            .is_none());
        let final_batch = flush_receipt_group(&mut hour)
            .map_err(|error| format!("final receipt flush succeeds: {error:?}"))?
            .ok_or("EOF flushes the final batch")?;
        assert_eq!(final_batch.events.capacity(), final_batch.events.len());
        assert_eq!(
            final_batch
                .events
                .iter()
                .map(|event| event.sequence)
                .collect::<Vec<_>>(),
            vec![5, 6]
        );

        let mut ordinary = session_cursor_new();
        assert!(push_event(&mut ordinary, event_at(1, start))
            .map_err(|error| format!("ordinary cursor accepts its first event: {error:?}"))?
            .is_none());
        let ordinary_batch = push_event(&mut ordinary, event_at(2, start + second))
            .map_err(|error| format!("ordinary cursor accepts next receipt: {error:?}"))?
            .ok_or("next receipt flushes the ordinary batch")?;
        assert_eq!(ordinary_batch.events.capacity(), MAX_EVENTS_PER_RECEIPT);
        Ok(())
    }

    // A continuous session counts its events in a u64 with no cap (row w2-66): the count passes
    // the old 10,000,000 and the u32 range, and refuses only at the wrap.
    // REQ: OA-REG-013
    #[test]
    fn a_continuous_cursor_has_no_cap_on_its_total_and_refuses_only_the_wrap(
    ) -> Result<(), SessionError> {
        use crate::session::{
            session_cursor_new_continuous, session_cursor_new_with_budget, CutoffBudget,
        };
        let budget = CutoffBudget::for_profile(MAX_EVENTS_PER_RECEIPT)?;
        let mut capped = session_cursor_new_with_budget(MAX_RECORDED_PROFILE_EVENTS, budget)?;
        capped.total_events = MAX_RECORDED_PROFILE_EVENTS as u64;
        assert_eq!(
            push_event(&mut capped, event_at(1, 1_000_000_000)),
            Err(SessionError::SessionFull)
        );
        let mut cursor = session_cursor_new_continuous(budget);
        cursor.total_events = u64::from(u32::MAX) + 5;
        assert!(push_event(&mut cursor, event_at(1, 1_000_000_000)).is_ok());
        assert_eq!(session_total_events(&cursor), u64::from(u32::MAX) + 6);
        cursor.total_events = u64::MAX;
        assert_eq!(
            push_event(&mut cursor, event_at(2, 1_000_000_000)),
            Err(SessionError::EventCountOverflow)
        );
        assert_eq!(session_total_events(&cursor), u64::MAX);
        Ok(())
    }

    // Derivation: a cursor of 1,000 events guarantees each of flight, route, weather and
    // adaptation 10 (a hundredth), and surveillance a hundredth in all over its six sensors: 2 for
    // each of the first four and 1 for the last two (ten over six is one, with four over). One
    // sensor of surveillance alone is admitted while the other accounts' unused 48 (three sensors of
    // 2, two of 1 and four sources of 10) stay free, so 952, then refused and counted as its own
    // (`SourceShareFull`, the cursor unchanged); every other account then takes its guarantee
    // whatever the flood sent and no more, and the cursor ends full at exactly 1,000: 952 and the
    // other five sensors' 8 are surveillance's 960. The event in the 1,001st place is the whole
    // total's refusal (`SessionFull`), not an account's.
    // REQ: OA-TRK-451, OA-TRK-466, OA-TRK-473
    #[test]
    #[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
    fn a_source_over_its_share_cannot_take_what_the_others_have_not_used() {
        use super::{
            session_sensor_events, session_sensor_refused, session_source_events,
            session_source_refused, source_index,
        };
        let mut cursor = session_cursor_new_with_limit(1_000).unwrap();
        let base = 1_800_000_000_000_000_000i64;
        let mut next = 0u64;
        let mut push =
            |cursor: &mut super::SessionCursor, source: SourceKind, kind: ReportKind, seq: u64| {
                next += 1;
                let mut e = event_at(seq, base + next as i64);
                e.source = source;
                if let EventKind::Position { accuracy, .. } = &mut e.kind {
                    accuracy.kind = kind;
                }
                push_event(cursor, e).map(|_| ())
            };
        let mut seq = 0;
        let mut direct = 0;
        loop {
            seq += 1;
            match push(
                &mut cursor,
                SourceKind::Surveillance,
                ReportKind::Direct,
                seq,
            ) {
                Ok(()) => direct += 1,
                Err(SessionError::SourceShareFull) => break,
                Err(other) => panic!("{other:?}"),
            }
        }
        assert_eq!(direct, 952);
        assert_eq!(
            session_source_refused(&cursor)[source_index(SourceKind::Surveillance)],
            1
        );
        for (n, source) in [
            SourceKind::Flight,
            SourceKind::Route,
            SourceKind::Weather,
            SourceKind::Adaptation,
        ]
        .into_iter()
        .enumerate()
        {
            for k in 1..=10u64 {
                assert_eq!(
                    push(&mut cursor, source, ReportKind::Direct, k),
                    Ok(()),
                    "{source:?} {k}"
                );
            }
            // The eleventh is over its share and the rest is not free (the unused shares of the
            // accounts still to come).
            assert_eq!(
                push(&mut cursor, source, ReportKind::Direct, 51),
                Err(SessionError::SourceShareFull),
                "{n}"
            );
        }
        for (n, kind) in [
            ReportKind::Adsr,
            ReportKind::Tisb,
            ReportKind::Mlat,
            ReportKind::Other,
            ReportKind::Wam,
        ]
        .into_iter()
        .enumerate()
        {
            let guaranteed = if n < 3 { 2 } else { 1 };
            for k in 1..=guaranteed {
                assert_eq!(
                    push(
                        &mut cursor,
                        SourceKind::Surveillance,
                        kind,
                        2_000 + 10 * n as u64 + k
                    ),
                    Ok(()),
                    "{kind:?} {k}"
                );
            }
            // One past its guarantee meets the unused guarantees of the sensors still to come, and the last
            // meets the whole total, which is full.
            let expected = if n == 4 {
                SessionError::SessionFull
            } else {
                SessionError::SourceShareFull
            };
            assert_eq!(
                push(
                    &mut cursor,
                    SourceKind::Surveillance,
                    kind,
                    2_000 + 10 * n as u64 + guaranteed + 1
                ),
                Err(expected),
                "{kind:?}"
            );
        }
        assert_eq!(session_total_events(&cursor), 1_000);
        let counts = session_source_events(&cursor);
        assert_eq!(counts, [960, 10, 10, 10, 10]);
        assert_eq!(session_sensor_events(&cursor), [952, 2, 2, 2, 1, 1]);
        assert_eq!(session_sensor_refused(&cursor), [1, 1, 1, 1, 1, 0]);
        let refused = session_source_refused(&cursor);
        assert_eq!(
            refused.iter().sum::<u64>(),
            1 + 4 + 4,
            "the flood's one, the eleventh of the four others, and one each of four sensors; \
             the last event met the whole total"
        );
    }

    // Derivation: a cursor of 10,000 events guarantees surveillance 100 over its six sensors, 17
    // for each of the first four and 16 for the last two, and each other source 100. A flood of
    // TIS-B reports alone is admitted while the unused guarantees of the five other sensors (83)
    // and four other sources (400) stay free, so 9,517; the rest are refused and counted for
    // TIS-B. Direct ADS-B, ADS-R and multilateration then each get every one of their 17, and
    // flight its 100: one sensor flooding does not take what the others are guaranteed.
    // REQ: OA-TRK-451, OA-TRK-466, OA-TRK-473
    #[test]
    #[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
    fn one_sensor_flooding_leaves_every_other_sensor_its_share() {
        use super::{session_sensor_events, session_sensor_refused};
        let mut cursor = session_cursor_new_with_limit(10_000).unwrap();
        let base = 1_800_000_000_000_000_000i64;
        let mut seq = 0u64;
        let mut push = |cursor: &mut super::SessionCursor, source: SourceKind, kind: ReportKind| {
            seq += 1;
            let mut e = event_at(seq, base + seq as i64);
            e.source = source;
            if let EventKind::Position { accuracy, .. } = &mut e.kind {
                accuracy.kind = kind;
            }
            push_event(cursor, e).map(|_| ())
        };
        let mut tisb_in = 0u64;
        let mut tisb_out = 0u64;
        for _ in 0..20_000 {
            match push(&mut cursor, SourceKind::Surveillance, ReportKind::Tisb) {
                Ok(()) => tisb_in += 1,
                Err(SessionError::SourceShareFull) => tisb_out += 1,
                Err(other) => panic!("{other:?}"),
            }
        }
        assert_eq!((tisb_in, tisb_out), (9_517, 10_483));
        for kind in [ReportKind::Direct, ReportKind::Adsr, ReportKind::Mlat] {
            for k in 0..17 {
                assert_eq!(
                    push(&mut cursor, SourceKind::Surveillance, kind),
                    Ok(()),
                    "{kind:?} {k}"
                );
            }
        }
        for k in 0..100 {
            assert_eq!(
                push(&mut cursor, SourceKind::Flight, ReportKind::Direct),
                Ok(()),
                "{k}"
            );
        }
        // Direct ADS-B, ADS-R and multilateration lost nothing; TIS-B lost its excess.
        assert_eq!(session_sensor_events(&cursor), [17, 17, 9_517, 17, 0, 0]);
        assert_eq!(session_sensor_refused(&cursor), [0, 0, 10_483, 0, 0, 0]);
    }

    // The six sensors' guarantees are surveillance's whole hundredth at every cap, and each of the
    // first five has at least one wherever a fifth of the hundredth was at least one (caps from 500).
    // REQ: OA-TRK-451, OA-TRK-466, OA-TRK-473
    #[test]
    fn the_sensors_share_the_whole_hundredth_and_none_loses_its_place_at_a_small_cap() {
        use super::{account_share, REPORT_KINDS};
        for cap in 0..=2_000u64 {
            let shares: Vec<u64> = (0..REPORT_KINDS).map(|ix| account_share(ix, cap)).collect();
            assert_eq!(shares.iter().sum::<u64>(), cap / 100, "{cap}");
            if cap >= 500 {
                assert!(shares.iter().take(5).all(|&s| s >= 1), "{cap} {shares:?}");
            }
        }
    }

    // Derivation: a cursor that runs until stopped has no total, so no share is held back, and a
    // source under a hundredth of a capped cursor is never refused whatever the others sent.
    // REQ: OA-TRK-451
    #[test]
    #[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
    fn a_continuous_cursor_has_no_share_and_a_source_under_its_share_is_never_refused() {
        use super::{
            session_cursor_new_continuous, session_source_refused, CutoffBudget,
            SOURCE_SHARE_DIVISOR,
        };
        let budget = CutoffBudget::for_profile(MAX_EVENTS_PER_RECEIPT).unwrap();
        let mut cursor = session_cursor_new_continuous(budget);
        for seq in 1..=5_000u64 {
            let e = event_at(seq, 1_800_000_000_000_000_000 + seq as i64);
            assert!(push_event(&mut cursor, e).is_ok());
        }
        assert_eq!(session_source_refused(&cursor), [0; 5]);
        assert_eq!(SOURCE_SHARE_DIVISOR, 100);
    }
}
