//! The aircraft's own vertical rate, kept from its own reports, for the prediction of a descent the
//! tracker has not yet followed. Core (pure, no allocation).

/// A report this old, nanoseconds, or older is not used (the newest report must be at most this
/// far before the time asked, and the reference altitude at most this far before the newest).
pub const OWN_RATE_FRESH_NS: i64 = 10_000_000_000;
/// The least span between the reference altitude and the newest report that gives a rate from
/// the change of altitude, nanoseconds: a step over a shorter span is no rate.
pub const OWN_RATE_MIN_SPAN_NS: i64 = 4_000_000_000;
/// The margin on the own rate, in tenths (12 is 1.2 times).
pub const OWN_RATE_MARGIN_TENTHS: i64 = 12;
/// The lowest altitude the evidence holds, feet (the session's own bound); lower is held as this.
const ALT_MIN_FT: i32 = -2_000;
/// The highest altitude the evidence holds, feet (the session's own bound); higher is held as this.
const ALT_MAX_FT: i32 = 100_000;
/// Bits of the packed word that hold the altitude, above [`ALT_MIN_FT`].
const ALT_BITS: u32 = 17;
/// The reference time is held as milliseconds modulo this (14 bits), which is more than the fresh
/// span, so its age before the newest report is exact to the millisecond.
const MS_WRAP: i64 = 1 << 14;
/// No reported rate.
const NO_RATE: i16 = i16::MIN;
/// The fresh span, milliseconds.
const FRESH_MS: i64 = OWN_RATE_FRESH_NS / 1_000_000;
/// The least span, milliseconds.
const MIN_SPAN_MS: i64 = OWN_RATE_MIN_SPAN_NS / 1_000_000;

fn ms_of(ns: i64) -> i64 {
    i64::div_euclid(ns, 1_000_000)
}

/// The descent, feet per minute and negative, of an own descent of `rate_fpm` (negative) with its
/// margin of [`OWN_RATE_MARGIN_TENTHS`] tenths, rounded up in magnitude.
pub(crate) fn margined_descent_fpm(rate_fpm: i32) -> i32 {
    let magnitude = i64::from(rate_fpm).abs();
    let margined = (magnitude * OWN_RATE_MARGIN_TENTHS + 9) / 10;
    -(i32::try_from(margined).unwrap_or(i32::MAX))
}

/// What an aircraft's own reports say of its vertical rate: its newest report, with the rate the
/// report carried, and one held earlier altitude. 16 bytes.
///
/// The held altitude (the reference) is the oldest report seen that is at most
/// [`OWN_RATE_FRESH_NS`] before the newest one; when it grows older than that, the report before
/// the newest takes its place (so a rate from the change of altitude is missing until that
/// reference is [`OWN_RATE_MIN_SPAN_NS`] old). Times of the reference are held to the millisecond.
// A7.2: cold per-aircraft evidence, bounded by the shell's table of aircraft.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OwnRate {
    newest_ns: i64,
    /// Bits 0..17: the newest altitude less [`ALT_MIN_FT`]. Bits 17..31: the reference's time in
    /// milliseconds modulo [`MS_WRAP`].
    packed: u32,
    /// The rate the newest report carried, [`NO_RATE`] if none (and a rate beyond `i16` saturates).
    reported_fpm: i16,
    /// The newest altitude less the reference altitude, feet.
    delta_ft: i16,
}

impl OwnRate {
    /// The evidence of a first report.
    pub fn new(source_ns: i64, alt_ft: i32, reported_fpm: Option<i32>) -> OwnRate {
        OwnRate {
            newest_ns: source_ns,
            packed: pack(alt_ft, ms_of(source_ns)),
            reported_fpm: encode_rate(reported_fpm),
            delta_ft: 0,
        }
    }

    /// The evidence as its stored words, for a session's state: the newest time, the packed
    /// altitude and reference time, the reported rate and the change of altitude.
    pub fn parts(&self) -> (i64, u32, i16, i16) {
        let OwnRate {
            newest_ns,
            packed,
            reported_fpm,
            delta_ft,
        } = *self;
        (newest_ns, packed, reported_fpm, delta_ft)
    }

    /// The evidence [`OwnRate::parts`] gave.
    pub fn from_parts(
        (newest_ns, packed, reported_fpm, delta_ft): (i64, u32, i16, i16),
    ) -> OwnRate {
        OwnRate {
            newest_ns,
            packed,
            reported_fpm,
            delta_ft,
        }
    }

    /// The time of the newest report, nanoseconds.
    pub fn newest_ns(&self) -> i64 {
        self.newest_ns
    }

    /// The altitude of the newest report, feet.
    pub fn newest_alt_ft(&self) -> i32 {
        i32::try_from(self.packed & ((1 << ALT_BITS) - 1)).map_or(ALT_MIN_FT, |a| a + ALT_MIN_FT)
    }

    /// The reference's age before the newest report, milliseconds.
    fn reference_age_ms(&self) -> i64 {
        let held = i64::from(self.packed >> ALT_BITS);
        i64::rem_euclid(ms_of(self.newest_ns) - held, MS_WRAP)
    }

    /// Takes a report. One no newer than the newest is left out.
    pub fn note(&mut self, source_ns: i64, alt_ft: i32, reported_fpm: Option<i32>) {
        if source_ns <= self.newest_ns {
            return;
        }
        let (old_ns, old_alt) = (self.newest_ns, self.newest_alt_ft());
        let alt = alt_ft.clamp(ALT_MIN_FT, ALT_MAX_FT);
        let step_ms = ms_of(source_ns) - ms_of(old_ns);
        let age = self.reference_age_ms() + step_ms;
        let fits = |d: i64| i16::try_from(d).is_ok_and(|d| d != i16::MIN);
        let kept = i64::from(self.delta_ft) + i64::from(alt) - i64::from(old_alt);
        let previous = i64::from(alt) - i64::from(old_alt);
        let (ref_ms, delta) = if age <= FRESH_MS && fits(kept) {
            (ms_of(source_ns) - age, kept)
        } else if step_ms <= FRESH_MS && fits(previous) {
            (ms_of(old_ns), previous)
        } else {
            (ms_of(source_ns), 0)
        };
        self.newest_ns = source_ns;
        self.packed = pack(alt, ref_ms);
        self.reported_fpm = encode_rate(reported_fpm);
        self.delta_ft = i16::try_from(delta).unwrap_or(0);
    }

    /// The rate the newest report carried, feet per minute, if it carried one and the report is at
    /// most `max_age_ns` before `now_ns` (and not after it).
    pub fn reported_fpm_within(&self, now_ns: i64, max_age_ns: i64) -> Option<i32> {
        let age = now_ns.checked_sub(self.newest_ns)?;
        if !(0..=max_age_ns).contains(&age) || self.reported_fpm == NO_RATE {
            return None;
        }
        Some(i32::from(self.reported_fpm))
    }

    /// The rate of the change of altitude from the reference to the newest report, feet per minute,
    /// if the reference is at least [`OWN_RATE_MIN_SPAN_NS`] and at most [`OWN_RATE_FRESH_NS`]
    /// before the newest report, else none. It depends on the altitudes only.
    pub fn altitude_rate_fpm(&self) -> Option<i32> {
        let span = self.reference_age_ms();
        if !(MIN_SPAN_MS..=FRESH_MS).contains(&span) {
            return None;
        }
        let change = i64::from(self.delta_ft) * 60_000;
        let half = span / 2;
        let rate = if change >= 0 {
            (change + half) / span
        } else {
            (change - half) / span
        };
        i32::try_from(rate).ok()
    }

    /// The aircraft's own vertical rate at `now_ns`, feet per minute, or none: the rate the newest
    /// report carried, failing that [`OwnRate::altitude_rate_fpm`], and none when the newest report
    /// is after `now_ns` or more than `max_age_ns` before it.
    pub fn rate_fpm_within(&self, now_ns: i64, max_age_ns: i64) -> Option<i32> {
        let age = now_ns.checked_sub(self.newest_ns)?;
        if !(0..=max_age_ns).contains(&age) {
            return None;
        }
        self.reported_fpm_within(now_ns, max_age_ns)
            .or_else(|| self.altitude_rate_fpm())
    }

    /// [`OwnRate::rate_fpm_within`] for [`OWN_RATE_FRESH_NS`], the age the terrain warning takes.
    pub fn rate_fpm_at(&self, now_ns: i64) -> Option<i32> {
        self.rate_fpm_within(now_ns, OWN_RATE_FRESH_NS)
    }
}

fn pack(alt_ft: i32, ref_ms: i64) -> u32 {
    let alt = alt_ft.clamp(ALT_MIN_FT, ALT_MAX_FT) - ALT_MIN_FT;
    let held = i64::rem_euclid(ref_ms, MS_WRAP);
    u32::try_from(alt).unwrap_or(0) + (u32::try_from(held).unwrap_or(0) << ALT_BITS)
}

fn encode_rate(rate_fpm: Option<i32>) -> i16 {
    rate_fpm.map_or(NO_RATE, |r| {
        i16::try_from(r.clamp(i32::from(i16::MIN) + 1, i32::from(i16::MAX))).unwrap_or(NO_RATE)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-REG-155
    #[test]
    fn evidence_made_from_its_parts_gives_the_same_rates() {
        let mut held = OwnRate::new(1_000_000_000, 20_000, Some(-600));
        held.note(7_000_000_000, 19_400, Some(-640));
        let mut back = OwnRate::from_parts(held.parts());
        assert_eq!(back, held);
        assert_eq!(back.newest_ns(), 7_000_000_000);
        assert_eq!(back.altitude_rate_fpm(), Some(-6_000));
        held.note(9_000_000_000, 19_200, None);
        back.note(9_000_000_000, 19_200, None);
        assert_eq!(back, held);
    }
}
