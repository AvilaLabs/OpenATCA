//! What one source may take of the track table (OA-TRK-450, row w2-63).
//!
//! A track whose first report no flight plan or radar plot backs (not corroborated) belongs to the
//! pool of the source that reported it. A source's pool holds at most a quarter of the table (and at
//! least [`POOL_FLOOR`]), and no unbacked address is taken while the free places are down to the
//! reserve ([`RESERVE`], or an eighth of a table under [`RESERVE_FROM`]) that is kept for backed
//! ones: the pool of a source is the smaller of the quarter and the free places above the reserve.
//! A new address arriving when it may not be taken is refused and counted; no track is ever ended to
//! make room. An uncorroborated track leaves the pool when it is confirmed, and is confirmed only
//! with a token of its source's bucket ([`CONFIRM_RATE_PER_S`] a second, at most [`CONFIRM_BURST`]
//! saved) and only while the free places are above the reserve. The buckets are not asked in the
//! first [`BYPASS_NS`] after the tracker's first report (a restart is a failover and an aircraft
//! nothing backs must not wait for its track); the pool and the reserve still apply, and each
//! confirmation made so is counted. A track that has its reports and no confirmation stays
//! tentative, counted once. Corroborated tracks are in no pool and need no token.
//!
//! Derivation of the figures, all ours (no standard sets an admission quota for a tracker). Forged
//! tracks that confirm are held for the drop age after their last report, 60 s, so one source can
//! hold at most 32 x 60 + 128 = 2,048 of them once the first 120 s are over, plus its pool of a
//! quarter of the table: 3,072 of the 12,288 of the session profile, 5,120 in all. That leaves 7,168
//! for real traffic, 210 fewer than the 7,378 live tracks of the busiest real hour (17 Nov 2026), so
//! at that worst instant a sustained flood from one source could cost real aircraft that nothing
//! backs about 210 places. It could not cost a backed aircraft one: the reserve of 512 is never
//! given to an unbacked address, and 512 is 60 s of the real hour's p99 of 7 births a second, about
//! 420, rounded up. 32 a second is above the peak of real confirmations measured on that hour (see
//! the requirement for the figure).

use oa_field_codec::{CodecError, Dec, Enc};

/// Sources with a budget of their own.
pub(crate) const SOURCES: usize = 64;

/// Of the table, the share one source's uncorroborated tentative tracks may hold: a quarter.
pub const POOL_DIVISOR: usize = 4;
/// The least a pool holds: a quarter of a small table is fewer aircraft than one scan of a small
/// airport brings.
pub const POOL_FLOOR: usize = 128;
/// A table of fewer places than this is a test or a toy, not a profile: it has no pool limit and no
/// reserve (a reserve of a few places would stop its last unbacked track from confirming).
pub const TOY_TABLE: usize = 256;
/// The places kept for backed newcomers: no unbacked address is admitted or confirmed while the free
/// places are this few or fewer. 60 s at the real hour's p99 of 7 births a second is about 420,
/// rounded up to 512. A table of under 2,048 keeps an eighth.
pub const RESERVE: usize = 512;
/// The tables of this size or more keep [`RESERVE`].
pub const RESERVE_FROM: usize = 2_048;
/// After a tracker starts the buckets are not asked for this long (a restart is a failover and an
/// aircraft with no plan or radar must not wait for the bucket); the pool and the reserve still
/// apply.
pub const BYPASS_NS: i64 = 120 * 1_000_000_000;
/// Confirmations of uncorroborated tracks one source may make in a second.
pub const CONFIRM_RATE_PER_S: u32 = 32;
/// Confirmations one source may save up (the bucket's size).
pub const CONFIRM_BURST: u32 = 128;
/// A token in thousandths, so the refill of a short interval is not lost.
const MILLI: u64 = 1_000;
/// Refill time of a thousandth of a token, ns: 1e9 / (32 x 1,000) = 31,250, exact.
const NS_PER_MILLI: i64 = 1_000_000_000 / (CONFIRM_RATE_PER_S as i64 * MILLI as i64);
const _: () = assert!(NS_PER_MILLI * CONFIRM_RATE_PER_S as i64 * MILLI as i64 == 1_000_000_000);

/// One source's pool count and token bucket.
#[derive(Clone, Copy)]
struct Budget {
    id: u16,
    used: bool,
    /// Uncorroborated tentative tracks of the source now.
    pooled: u32,
    /// Tokens in thousandths.
    tokens_milli: u64,
    /// The time the bucket was last refilled; `i64::MIN` before its first use.
    at_ns: i64,
}

const UNUSED: Budget = Budget {
    id: 0,
    used: false,
    pooled: 0,
    // Not read: the first `take_token` of a source fills its bucket (`at_ns` is still unset).
    tokens_milli: 0,
    at_ns: i64::MIN,
};

/// The budgets of the sources seen, [`SOURCES`] of them. Sources past the table share the last
/// entry (counted nowhere else: a tracker has far fewer sensors than 64).
#[derive(Clone, Copy)]
pub(crate) struct FloodState {
    budgets: [Budget; SOURCES],
    /// The time of the first report the tracker took; `i64::MIN` before it.
    born_ns: i64,
}

impl FloodState {
    pub(crate) const fn new() -> Self {
        FloodState {
            budgets: [UNUSED; SOURCES],
            born_ns: i64::MIN,
        }
    }

    /// Notes the time of a report: the first one starts the clock of the start-up bypass.
    pub(crate) fn note_time(&mut self, now_ns: i64) {
        if self.born_ns == i64::MIN {
            self.born_ns = now_ns;
        }
    }

    /// Whether `now_ns` is inside the first [`BYPASS_NS`] after the first report.
    pub(crate) fn in_bypass(&self, now_ns: i64) -> bool {
        self.born_ns != i64::MIN && now_ns.saturating_sub(self.born_ns) < BYPASS_NS
    }

    /// The index of the entry of `id`: its own, else the first unused (taken), else the last.
    fn entry(&mut self, id: u16) -> usize {
        let at = self
            .budgets
            .iter()
            .position(|b| b.used && b.id == id)
            .or_else(|| self.budgets.iter().position(|b| !b.used))
            .unwrap_or(SOURCES - 1);
        if let Some(b) = self.budgets.get_mut(at) {
            if !b.used {
                b.used = true;
                b.id = id;
            }
        }
        at
    }

    /// Whether the pool of `id` has room under `cap` tracks.
    pub(crate) fn pool_has_room(&mut self, id: u16, cap: usize) -> bool {
        let at = self.entry(id);
        self.budgets
            .get(at)
            .is_some_and(|b| usize::try_from(b.pooled).is_ok_and(|n| n < cap))
    }

    /// One more uncorroborated tentative track of `id`.
    pub(crate) fn pool_add(&mut self, id: u16) {
        let at = self.entry(id);
        if let Some(b) = self.budgets.get_mut(at) {
            b.pooled = b.pooled.saturating_add(1);
        }
    }

    /// One fewer, when a track of `id` is confirmed, corroborated or ended.
    pub(crate) fn pool_release(&mut self, id: u16) {
        let at = self.entry(id);
        if let Some(b) = self.budgets.get_mut(at) {
            b.pooled = b.pooled.saturating_sub(1);
        }
    }

    /// Takes one token of `id` at `now_ns`: false when the bucket holds less than a whole one.
    /// The bucket is refilled for the time since its last use (never for time going backwards).
    pub(crate) fn take_token(&mut self, id: u16, now_ns: i64) -> bool {
        let at = self.entry(id);
        let Some(b) = self.budgets.get_mut(at) else {
            return false;
        };
        let full = u64::from(CONFIRM_BURST) * MILLI;
        if b.at_ns == i64::MIN {
            b.at_ns = now_ns;
            b.tokens_milli = full;
        } else if now_ns > b.at_ns {
            // A thousandth of a token is NS_PER_MILLI of refill. The time kept is only that of the
            // whole thousandths gained, so a bucket asked often is not short-changed by rounding.
            let gained = u64::try_from((now_ns - b.at_ns) / NS_PER_MILLI).unwrap_or(u64::MAX);
            let total = b.tokens_milli.saturating_add(gained);
            if total >= full {
                b.tokens_milli = full;
                b.at_ns = now_ns;
            } else {
                b.tokens_milli = total;
                b.at_ns += i64::try_from(gained).unwrap_or(0) * NS_PER_MILLI;
            }
        }
        if b.tokens_milli >= MILLI {
            b.tokens_milli -= MILLI;
            true
        } else {
            false
        }
    }

    /// The pool count of `id`; 0 for a source not seen. For tests and the report.
    pub(crate) fn pooled(&self, id: u16) -> u32 {
        self.budgets
            .iter()
            .find(|b| b.used && b.id == id)
            .map_or(0, |b| b.pooled)
    }
}

pub(crate) fn flood_encode(f: &FloodState, enc: &mut Enc) {
    let FloodState { budgets, born_ns } = f;
    for budget in budgets {
        let Budget {
            id,
            used,
            pooled,
            tokens_milli,
            at_ns,
        } = budget;
        enc.u16(*id);
        enc.bool(*used);
        enc.u32(*pooled);
        enc.u64(*tokens_milli);
        enc.i64(*at_ns);
    }
    enc.i64(*born_ns);
}

pub(crate) fn flood_decode(dec: &mut Dec<'_>) -> Result<FloodState, CodecError> {
    let mut budgets = [UNUSED; SOURCES];
    for budget in &mut budgets {
        *budget = Budget {
            id: dec.u16()?,
            used: dec.bool()?,
            pooled: dec.u32()?,
            tokens_milli: dec.u64()?,
            at_ns: dec.i64()?,
        };
    }
    Ok(FloodState {
        budgets,
        born_ns: dec.i64()?,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000_000;

    // Derivation: a new bucket holds the burst, 128 tokens. 128 takes at one instant succeed and
    // the 129th fails. One token is 1 / 32 s = 31,250,000 ns of refill: 31,249,999 ns gain 999
    // thousandths and fail, 31,250,000 ns gain 1,000 and succeed.
    // REQ: OA-TRK-450
    #[test]
    fn the_bucket_holds_the_burst_and_refills_one_token_in_31_250_000_ns() {
        let mut f = FloodState::new();
        for k in 0..CONFIRM_BURST {
            assert!(f.take_token(7, 100 * S), "{k}");
        }
        assert!(!f.take_token(7, 100 * S));
        assert!(!f.take_token(7, 100 * S + 31_249_999));
        // The failed try refilled 999 thousandths; one nanosecond more makes a whole token.
        assert!(f.take_token(7, 100 * S + 31_250_000));
        assert!(!f.take_token(7, 100 * S + 31_250_000));
    }

    // The bucket never holds more than the burst, however long it was left, and never refills
    // for time that goes backwards.
    // REQ: OA-TRK-450
    #[test]
    fn a_long_wait_saves_only_the_burst_and_time_going_back_gives_nothing() {
        let mut f = FloodState::new();
        assert!(f.take_token(1, 0));
        let later = 10_000 * S;
        for k in 0..CONFIRM_BURST {
            assert!(f.take_token(1, later), "{k}");
        }
        assert!(!f.take_token(1, later));
        assert!(!f.take_token(1, later - 5 * S));
        assert!(!f.take_token(1, later));
    }

    // A bucket asked a million times a second (a flood) still refills at 32 a second: the time
    // kept is that of the whole thousandths gained, so rounding takes nothing.
    // Derivation: drained at t = 0, asked every 1,000 ns for one second (1,000,000 asks), it gives
    // 32 tokens, one at each multiple of 31.25 ms (31,250 asks), the last at exactly 1 s.
    // REQ: OA-TRK-450
    #[test]
    fn a_bucket_asked_very_often_still_refills_at_32_a_second() {
        let mut f = FloodState::new();
        for _ in 0..CONFIRM_BURST {
            assert!(f.take_token(3, 0));
        }
        let mut got = 0;
        for k in 1..=1_000_000_i64 {
            if f.take_token(3, k * 1_000) {
                got += 1;
            }
        }
        assert_eq!(got, 32);
    }

    // One source's tokens and pool are its own; the table of 64 sources gives the 65th the last
    // entry.
    // REQ: OA-TRK-450
    #[test]
    fn sources_have_budgets_of_their_own_and_the_table_is_bounded() {
        let mut f = FloodState::new();
        for _ in 0..CONFIRM_BURST {
            assert!(f.take_token(1, 0));
        }
        assert!(!f.take_token(1, 0));
        assert!(f.take_token(2, 0));
        assert!(f.pool_has_room(1, 2));
        f.pool_add(1);
        f.pool_add(1);
        assert!(!f.pool_has_room(1, 2));
        assert!(f.pool_has_room(1, 3));
        assert!(f.pool_has_room(2, 2));
        f.pool_release(1);
        assert!(f.pool_has_room(1, 2));
        f.pool_release(2);
        assert_eq!((f.pooled(1), f.pooled(2)), (1, 0));
        for id in 10..10 + SOURCES as u16 + 5 {
            f.pool_add(id);
        }
        // Past the table the last entry carries the surplus; nothing panics or grows.
        assert!(f.budgets.iter().all(|b| b.used));
        assert!(f.pooled(10 + SOURCES as u16 - 3) > 0);
    }

    // Derivation: the window is [first report, first report + 120 s): the last nanosecond inside it is
    // in, 120 s after is out, and before any report there is no window.
    // REQ: OA-TRK-450
    #[test]
    fn the_start_up_window_is_exactly_120_seconds_from_the_first_report() {
        let mut f = FloodState::new();
        assert!(!f.in_bypass(0));
        f.note_time(1_000);
        assert!(f.in_bypass(1_000));
        assert!(f.in_bypass(1_000 + BYPASS_NS - 1));
        assert!(!f.in_bypass(1_000 + BYPASS_NS));
        f.note_time(5_000);
        assert!(!f.in_bypass(1_000 + BYPASS_NS));
    }

    // Derivation: 64 sources have entries of their own; the 65th and later share the last one, so the
    // 65th takes from the bucket of the 64th, which holds 128 tokens in all.
    // REQ: OA-TRK-450
    #[test]
    fn sources_past_the_table_share_the_last_bucket() {
        let mut f = FloodState::new();
        for id in 0..SOURCES as u16 {
            assert!(f.take_token(id, 0));
        }
        // 127 tokens are left in the last bucket (one was taken above).
        for _ in 0..CONFIRM_BURST - 1 {
            assert!(f.take_token(SOURCES as u16, 0));
        }
        assert!(!f.take_token(SOURCES as u16 + 1, 0));
        assert!(!f.take_token(SOURCES as u16 - 1, 0));
    }
}
