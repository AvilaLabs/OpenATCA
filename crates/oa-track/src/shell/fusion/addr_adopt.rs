//! Address adoption (OA-TRK-443): a radar-born track and the ADS-B report of the same aircraft
//! become one track keyed by the address the aircraft broadcasts.
//!
//! Two paths, both default on ([`fusion_set_addr_adopt`] turns them off):
//!
//! 1. **Taking the address.** An ADS-B report for an address with no live track is looked for
//!    among the live radar-born tracks. If exactly one is inside the gate ([`ADOPT_CHI2`],
//!    [`ADOPT_MAX_M`]), holds the same discrete Mode 3/A code as the report and has a Mode C
//!    within [`ADOPT_ALT_FT`], that track takes the address as its key (the tracker's
//!    `tracker_rekey`) and the report is applied to it. Two or more such tracks: nothing is taken.
//! 2. **Retiring into the address track.** When a plot is ambiguous between a radar-born track and
//!    an address track, with no third track in its gate, and the two agree in code and altitude,
//!    the pair is followed. After [`ADOPT_RUN`] such plots at distinct times with no
//!    disagreement in between, the radar-born track ends at the end of the bucket (`tracker_retire`)
//!    and its plots go to the address track from then on.
//!
//! A radar that sends a plot of a radar-born track again with the Mode S address the first did not
//! have gives the track that address too, on two scans ([`take_from_plot`], OA-TRK-088).
//!
//! The identity comes from the 24-bit address the aircraft broadcasts; the code only confirms it,
//! and a code alone never joins anything. A disagreement of code, or of altitude, at any step
//! stops the path; an address that has a live track is never taken by a radar track.
//! Every adoption and retirement is written to a bounded record ([`AdoptRecord`]) that the
//! caller reads with [`fusion_adoptions`].

use super::bytes::{read_list, record, write_list, Field};
use super::*;
use crate::applied::AppliedSource;
use oa_field_codec::{CodecError, Dec, Enc};

use crate::fusion_params::{
    ADOPT_ADSB_AGE_NS, ADOPT_ALT_FT, ADOPT_CHI2, ADOPT_CODE_AGE_NS, ADOPT_LOG_MAX, ADOPT_MAX_M,
    ADOPT_MIN_SPAN_NS, ADOPT_PAIRS_MAX, ADOPT_PAIR_AGE_NS, ADOPT_PAIR_READS_PER_BUCKET,
    ADOPT_RENAMES_MAX, ADOPT_RUN, ADOPT_SCANS_PER_BUCKET,
};
use crate::shell::tracker::{
    tracker_held_ident, tracker_rekey, tracker_retire, tracker_tentative_iter,
};

/// The non-ICAO address bit of an ADS-B key (`oa_adsb::NON_ICAO`).
const NON_ICAO_BIT: u32 = 1 << 24;

/// An address adoption took the address as the radar track's key.
pub const ADOPT_TAKEN: u8 = 0;
/// A radar-born track retired into an address track.
pub const ADOPT_RETIRED: u8 = 1;

/// What became of a radar-born track. Plain record (A1); A7.2: cold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AdoptRecord {
    /// The time of the decision, Unix ns (the report's, or the bucket's newest plot).
    pub t_ns: i64,
    /// [`ADOPT_TAKEN`] or [`ADOPT_RETIRED`].
    pub kind: u8,
    /// The radar-born key (the track's key before it, or the key that ended).
    pub radar_key: u32,
    /// The address: the track's new key, or the key of the track it retired into.
    pub addr: u32,
    /// The radar ordinal and the times of the track's first plot and confirming plot, from its
    /// birth record; `u16::MAX` and `i64::MIN` when the record was not kept.
    pub radar: u16,
    pub first_ns: i64,
    pub confirm_ns: i64,
}

/// A radar-born track and an address track followed through agreeing ambiguous plots.
#[derive(Debug, Clone, Copy)]
struct AdoptPair {
    radar_key: u32,
    addr: u32,
    n: u8,
    first_ns: i64,
    last_ns: i64,
}

/// The address a radar gave a radar-born track in a repeat timed `t_ns` (see [`take_from_plot`]).
#[derive(Debug, Clone, Copy)]
struct AddrOffer {
    radar_key: u32,
    addr: u32,
    t_ns: i64,
}

/// The state of the adoption. Plain tables made at start; A7.2: cold.
pub(super) struct AdoptState {
    pairs: Vec<AdoptPair>,
    offers: Vec<AddrOffer>,
    log: Vec<AdoptRecord>,
    scans_left: usize,
    reads_left: usize,
    /// The keys taken by an address in this bucket (old, new): decisions made before the change
    /// name the old key. At most [`ADOPT_RENAMES_MAX`]; a bucket that has taken that many refuses
    /// the next.
    renames: Vec<(u32, u32)>,
}

record! { AdoptPair { radar_key, addr, n, first_ns, last_ns } }
record! { AddrOffer { radar_key, addr, t_ns } }

impl AdoptState {
    pub(super) fn write(&self, enc: &mut Enc) -> Result<(), CodecError> {
        let AdoptState {
            pairs,
            offers,
            log,
            // A repeat is taken in a pass that does not begin a bucket, on what the last one left.
            scans_left,
            reads_left,
            renames,
        } = self;
        write_list(pairs, ADOPT_PAIRS_MAX, "fusion.adopt_pairs", enc)?;
        write_list(offers, ADOPT_PAIRS_MAX, "fusion.adopt_offers", enc)?;
        write_list(log, ADOPT_LOG_MAX, "fusion.adopt_log", enc)?;
        write_list(renames, ADOPT_RENAMES_MAX, "fusion.adopt_renames", enc)?;
        (*scans_left, *reads_left).write(enc);
        Ok(())
    }

    /// The pairs followed now, none yet taken.
    pub(super) fn waiting(&self) -> usize {
        self.pairs.len()
    }

    pub(super) fn read(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        read_list(&mut self.pairs, ADOPT_PAIRS_MAX, "fusion.adopt_pairs", dec)?;
        read_list(
            &mut self.offers,
            ADOPT_PAIRS_MAX,
            "fusion.adopt_offers",
            dec,
        )?;
        read_list(&mut self.log, ADOPT_LOG_MAX, "fusion.adopt_log", dec)?;
        read_list(
            &mut self.renames,
            ADOPT_RENAMES_MAX,
            "fusion.adopt_renames",
            dec,
        )?;
        (self.scans_left, self.reads_left) = Field::read(dec)?;
        Ok(())
    }
}

pub(super) fn adopt_state_new() -> AdoptState {
    AdoptState {
        pairs: Vec::with_capacity(ADOPT_PAIRS_MAX),
        offers: Vec::with_capacity(ADOPT_PAIRS_MAX),
        log: Vec::with_capacity(ADOPT_LOG_MAX),
        scans_left: ADOPT_SCANS_PER_BUCKET,
        reads_left: ADOPT_PAIR_READS_PER_BUCKET,
        renames: Vec::with_capacity(ADOPT_RENAMES_MAX),
    }
}

/// Bytes the adoption's tables reserve (zero with it off).
pub fn fusion_addr_adopt_bytes(f: &Fusion) -> usize {
    f.adopt.as_ref().map_or(0, |a| {
        a.pairs.capacity() * core::mem::size_of::<AdoptPair>()
            + a.offers.capacity() * core::mem::size_of::<AddrOffer>()
            + a.log.capacity() * core::mem::size_of::<AdoptRecord>()
            + a.renames.capacity() * core::mem::size_of::<(u32, u32)>()
    })
}

/// Turns the adoption on or off. It starts off: it writes a bounded record that its consumer must
/// read and empty (`fusion_clear_adoptions`) at least once a minute of data, and only a consumer
/// that does turns it on; one that does not has the adoption refused, and counted, once the record
/// is full. Turning it on again keeps the tables it has, with the record; turning it off drops them.
pub fn fusion_set_addr_adopt(f: &mut Fusion, on: bool) {
    if !on {
        f.adopt = None;
    } else if f.adopt.is_none() {
        f.adopt = Some(adopt_state_new());
    }
    f.stats.network_fusion_owned_bytes = fusion_network_owned_bytes(f);
}

/// The adoptions and retirements recorded so far, oldest first (at most `ADOPT_LOG_MAX`; later
/// ones are counted in `FusionStats::adopt_log_full`).
pub fn fusion_adoptions(f: &Fusion) -> &[AdoptRecord] {
    f.adopt.as_ref().map_or(&[], |a| a.log.as_slice())
}

/// Empties the record, so a long run reads it in parts.
pub fn fusion_clear_adoptions(f: &mut Fusion) {
    if let Some(a) = f.adopt.as_mut() {
        a.log.clear();
    }
}

/// The work of a bucket starts again.
pub(super) fn adopt_new_bucket(f: &mut Fusion) {
    if let Some(a) = f.adopt.as_mut() {
        a.scans_left = ADOPT_SCANS_PER_BUCKET;
        a.reads_left = ADOPT_PAIR_READS_PER_BUCKET;
        a.renames.clear();
    }
}

/// The decision with its key as the tracker now has it: a plot decided for a radar handle that an
/// address has since taken goes to the address.
pub(super) fn renamed(f: &Fusion, mut dj: Decision) -> Decision {
    if let Some((_, new)) = f
        .adopt
        .as_ref()
        .and_then(|a| a.renames.iter().find(|(old, _)| *old == dj.key))
    {
        dj.key = *new;
        dj.m.addr = *new;
    }
    dj
}

/// A track's held Mode 3/A code and its conflict level.
pub(super) type Held = (u16, u8);

/// Whether two tracks agree on one discrete Mode 3/A code and on a Mode C within the slack. A code
/// that differs, is absent, is not discrete, or carries a conflict mark never agrees, and a row
/// with no altitude never agrees.
pub(super) fn rows_agree(ha: Held, a: &OutRow, hb: Held, b: &OutRow) -> bool {
    code_agrees(ha, hb)
        && a.flags & O_HAS_ALT != 0
        && b.flags & O_HAS_ALT != 0
        && (f64::from(a.alt_ft) - f64::from(b.alt_ft)).abs() <= ADOPT_ALT_FT
}

/// The code half of [`rows_agree`].
pub(super) fn code_agrees(a: Held, b: Held) -> bool {
    a.0 != NO_IDENT && a.0 == b.0 && code_is_discrete(a.0) && a.1 == 0 && b.1 == 0
}

/// The held code of a live track as a decision at `now_ns` may use it: the code replaced by
/// [`NO_IDENT`] when it was not given within [`ADOPT_CODE_AGE_NS`] of `now_ns`, on either side.
pub(super) fn held_fresh(f: &Fusion, key: u32, now_ns: i64) -> Option<Held> {
    let (code, conflict, at) = tracker_held_ident(&f.tracker, key)?;
    let fresh = code != NO_IDENT
        && at != NO_IDENT_NS
        && now_ns.saturating_sub(at).saturating_abs() <= ADOPT_CODE_AGE_NS;
    Some((if fresh { code } else { NO_IDENT }, conflict))
}

/// Whether the address has had an ADS-B report within [`ADOPT_ADSB_AGE_NS`] of `now_ns`.
pub(super) fn adsb_fresh(f: &Fusion, addr: u32, now_ns: i64) -> bool {
    f.keyinfo.get(&addr).is_some_and(|k| {
        k.adsb_n > 0 && now_ns.saturating_sub(k.last_adsb_ns).saturating_abs() <= ADOPT_ADSB_AGE_NS
    })
}

/// What a live track in the gate of an ADS-B report is to the taking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    /// A radar-born track with the report's discrete code and a Mode C within the slack.
    Candidate,
    /// Any other track that may be the report's aircraft: its code and altitude agree or are
    /// not known (an address track included).
    Blocker,
    /// A code or an altitude known to differ.
    Excluded,
}

pub(super) fn judge(
    held: Option<Held>,
    row: &OutRow,
    ident: u16,
    alt_ft: i32,
    radar_born: bool,
) -> Verdict {
    let code = match held {
        Some((c, 0)) if c != NO_IDENT && code_is_discrete(c) => Some(c),
        _ => None,
    };
    if code.is_some_and(|c| c != ident) {
        return Verdict::Excluded;
    }
    let alt_known = !row.alt_ft.is_nan();
    if alt_known && (f64::from(row.alt_ft) - f64::from(alt_ft)).abs() > ADOPT_ALT_FT {
        return Verdict::Excluded;
    }
    if radar_born && code.is_some() && alt_known {
        Verdict::Candidate
    } else {
        Verdict::Blocker
    }
}

/// Whether the report lies inside the gate of the row: the chi-square of the offset against the
/// summed covariances, and the plain distance.
pub(super) fn inside_gate(row: &OutRow, m: &Measurement) -> bool {
    let ([x, y], cov) = plot_offset(row, m);
    d2_horizontal_offset(x, y, cov, [0.0; 3]) <= ADOPT_CHI2
        && x * x + y * y <= ADOPT_MAX_M * ADOPT_MAX_M
}

#[cfg(test)]
impl AdoptState {
    pub(super) fn pairs_view(&self) -> Vec<(u32, u32, u8, i64)> {
        self.pairs
            .iter()
            .map(|p| (p.radar_key, p.addr, p.n, p.last_ns))
            .collect()
    }

    pub(super) fn log_capacity(&self) -> usize {
        self.log.capacity()
    }

    pub(super) fn pairs_capacity(&self) -> usize {
        self.pairs.capacity()
    }

    pub(super) fn renames_capacity(&self) -> usize {
        self.renames.capacity()
    }

    pub(super) fn push_rename_for_test(&mut self, old: u32, new: u32) {
        self.renames.push((old, new));
    }

    pub(super) fn offers_capacity(&self) -> usize {
        self.offers.capacity()
    }

    pub(super) fn offer_size() -> usize {
        core::mem::size_of::<AddrOffer>()
    }

    pub(super) fn pair_size() -> usize {
        core::mem::size_of::<AdoptPair>()
    }

    pub(super) fn set_reads_left_for_test(&mut self, n: usize) {
        self.reads_left = n;
    }

    pub(super) fn reads_left_for_test(&self) -> usize {
        self.reads_left
    }

    pub(super) fn scans_left_for_test(&self) -> usize {
        self.scans_left
    }
}

/// Whether the address may be taken by a radar-born track at all: a 24-bit ICAO address that no
/// live track has, reported with a discrete code and an altitude.
pub(super) fn takeable(f: &Fusion, m: &Measurement) -> bool {
    m.addr < KEY_RADAR_BASE
        && m.addr & NON_ICAO_BIT == 0
        && m.ident != NO_IDENT
        && code_is_discrete(m.ident)
        && m.alt_ft != NONE_I32
        && !tracker_has_key(&f.tracker, m.addr)
}

/// Applies the ADS-B report `m`: path 1 first, so a radar-born track that takes the address is
/// the track the report updates.
pub(super) fn apply_report(f: &mut Fusion, m: &Measurement, out: &mut TrackOutput) {
    adopt_on_report(f, m);
    let seen = applied_log::counters_before(f);
    tracker_update(&mut f.tracker, m, out);
    applied_log::note(f, seen, m, Some(AppliedSource::Adsb(m.sensor)));
}

/// Path 1: the ADS-B report `m`, about to be applied. The one radar-born track that qualifies
/// takes `m.addr` as its key.
pub(super) fn adopt_on_report(f: &mut Fusion, m: &Measurement) {
    if f.adopt.is_none() || !takeable(f, m) {
        return;
    }
    if f.adopt.as_ref().is_some_and(|a| a.scans_left == 0) {
        f.stats.adopt_scan_deferred += 1;
        return;
    }
    if let Some(a) = f.adopt.as_mut() {
        a.scans_left -= 1;
    }
    let (mut cands, mut blockers, mut key) = (0u32, 0u32, NO_ADDR);
    for (k, _) in tracker_live_iter(&f.tracker).take(MAX_ASSOC_TRACKS) {
        if k == NO_ADDR {
            continue;
        }
        let Ok((row, true, _)) = forecast_at(f, k, m.toa_ns) else {
            continue;
        };
        if !inside_gate(&row, m) {
            continue;
        }
        let held = held_fresh(f, k, m.toa_ns);
        match judge(held, &row, m.ident, m.alt_ft, k >= KEY_RADAR_BASE) {
            Verdict::Candidate => {
                cands += 1;
                key = k;
            }
            Verdict::Blocker => blockers += 1,
            Verdict::Excluded => {}
        }
    }
    if cands == 0 {
        return;
    }
    // A tentative track in the gate may be the aircraft too: it blocks, unless its code or
    // altitude say it is another.
    for k in tracker_tentative_iter(&f.tracker).take(MAX_ASSOC_TRACKS) {
        let Ok((row, _, _)) = forecast_at(f, k, m.toa_ns) else {
            continue;
        };
        if !inside_gate(&row, m) {
            continue;
        }
        if judge(held_fresh(f, k, m.toa_ns), &row, m.ident, m.alt_ft, false) == Verdict::Blocker {
            blockers += 1;
        }
    }
    if blockers > 0 {
        f.stats.adopt_blocked += 1;
        return;
    }
    if cands > 1 {
        f.stats.adopt_two_or_more += 1;
        return;
    }
    take(f, key, m.addr, m.toa_ns);
}

/// The radar-born track `key` takes `addr`, if there is room to record it.
fn take(f: &mut Fusion, key: u32, addr: u32, t_ns: i64) {
    if !room_for_taking(f) {
        return;
    }
    if tracker_rekey(&mut f.tracker, key, addr) {
        rekey_bookkeeping(f, key, addr);
        applied_log::note_began(f, addr, t_ns);
        if let Some(a) = f.adopt.as_mut() {
            a.renames.push((key, addr));
            f.stats.adopt_renames_peak = f.stats.adopt_renames_peak.max(a.renames.len() as u64);
        }
        f.stats.adopt_taken += 1;
        record(f, ADOPT_TAKEN, key, addr, t_ns);
    }
}

/// A radar with scans of `period_ns` sent a plot of the radar-born track `key`, timed `t_ns`, again, now
/// with the Mode S address `addr`: it is the plot the track took, so nothing has to be matched. The track
/// takes the address when it is a 24-bit ICAO one that no track has, and a repeat of an earlier scan, at
/// most [`ADOPT_PAIR_AGE_NS`] old, named it too with none between that named another: one garbled reply
/// renames nothing.
pub(super) fn take_from_plot(f: &mut Fusion, key: u32, addr: u32, (t_ns, period_ns): (i64, i64)) {
    let icao = addr != 0 && addr & NON_ICAO_BIT == 0;
    let free = icao && !tracker_has_key(&f.tracker, addr);
    let Some(a) = f.adopt.as_mut() else { return };
    if !(KEY_RADAR_BASE..NO_ADDR).contains(&key) || !free {
        return;
    }
    let age = |o: &AddrOffer| t_ns.saturating_sub(o.t_ns);
    a.offers
        .retain(|o| o.radar_key == key || age(o) <= ADOPT_PAIR_AGE_NS);
    let held = a.offers.iter().position(|o| o.radar_key == key);
    let Some(offer) = held.and_then(|i| a.offers.get_mut(i)) else {
        if a.offers.len() < ADOPT_PAIRS_MAX {
            a.offers.push(AddrOffer {
                radar_key: key,
                addr,
                t_ns,
            });
        } else {
            f.stats.adopt_pair_full += 1;
        }
        return;
    };
    let apart = age(offer);
    if offer.addr != addr || apart > ADOPT_PAIR_AGE_NS {
        (offer.addr, offer.t_ns) = (addr, t_ns.max(offer.t_ns));
    } else if apart.saturating_mul(2) > period_ns {
        a.offers.retain(|o| o.radar_key != key);
        take(f, key, addr, t_ns);
    }
}

/// Whether the record and the renames of the bucket have room for one more taking; counts the
/// refusal when not, and the track keeps its radar key.
fn room_for_taking(f: &mut Fusion) -> bool {
    let (log_full, renames_full) = f.adopt.as_ref().map_or((true, true), |a| {
        (
            a.log.len() >= ADOPT_LOG_MAX,
            a.renames.len() >= ADOPT_RENAMES_MAX,
        )
    });
    f.stats.adopt_log_full += u64::from(log_full);
    f.stats.adopt_renames_full += u64::from(renames_full && !log_full);
    !log_full && !renames_full
}

/// The per-key tables of the fusion follow a track that changed key: what is keyed by the radar
/// handle and still means something under the address moves (the plot freshness), and what is
/// specific to a radar-only track is dropped (the detectors' records and the hold run), and the
/// tracker's marks of those detectors are cleared.
fn rekey_bookkeeping(f: &mut Fusion, old: u32, new: u32) {
    let radars = u16::try_from(f.sites.len()).unwrap_or(u16::MAX);
    for map in &mut f.plot_scan {
        for r in 0..radars {
            if let Some(t) = map.remove(&(old, r)) {
                let t = map.get(&(new, r)).map_or(t, |&u| u.max(t));
                // The entry of the old key was just removed, so its place is free for this one.
                let _ = map.insert((new, r), t);
            }
            f.hold_run.remove(&(old, r));
        }
    }
    seen_rekey(&mut f.seen_plots, old, new);
    f.codes.remove(&old);
    if let Some(sp) = f.split.as_mut() {
        sp.table.remove(&old);
        sp.evidence.remove(&old);
        sp.flagged.retain(|&k| k != old);
    }
    tracker_set_radars_split(&mut f.tracker, new, false);
    tracker_set_code_conflict(&mut f.tracker, new, false);
}

/// Appends a record, counting one that does not fit.
pub(super) fn record(f: &mut Fusion, kind: u8, radar_key: u32, addr: u32, t_ns: i64) {
    let (radar, first_ns, confirm_ns) = f
        .tracks
        .iter()
        .rev()
        .find(|r| r.key == radar_key)
        .map_or((u16::MAX, i64::MIN, i64::MIN), |r| {
            (r.radar, r.first_ns, r.confirm_ns)
        });
    let Some(a) = f.adopt.as_mut() else { return };
    if a.log.len() < ADOPT_LOG_MAX {
        a.log.push(AdoptRecord {
            t_ns,
            kind,
            radar_key,
            addr,
            radar,
            first_ns,
            confirm_ns,
        });
        f.stats.adopt_log_peak = f.stats.adopt_log_peak.max(a.log.len() as u64);
    } else {
        f.stats.adopt_log_full += 1;
    }
}

/// Path 2: plot `a` of a radar-bucket is ambiguous and was assigned the pair `k`. Finds the other
/// pair of the plot (the competitor) and whether a third track is in the gate, and follows the pair when it is a radar-born track and an address track that agree.
pub(super) fn note_ambiguous(
    f: &mut Fusion,
    t_ns: i64,
    a: usize,
    k: usize,
    pairs: &[Pair],
    infos: &[PairInfo],
) {
    // A pair needs an address that has had an ADS-B report (`adsb_fresh` below), and the fusion
    // keeps a record of each: with none, no pair can be followed and none is read.
    if f.adopt.is_none() || f.keyinfo.is_empty() {
        return;
    }
    let Some(own) = pairs.get(k) else { return };
    let reads = pairs.len();
    if f.adopt.as_ref().is_some_and(|s| s.reads_left < reads) {
        f.stats.adopt_scan_deferred += 1;
        return;
    }
    if let Some(s) = f.adopt.as_mut() {
        s.reads_left -= reads;
    }
    let (mut alt, mut others) = (None::<usize>, 0u32);
    for (i, p) in pairs.iter().enumerate() {
        if p.plot as usize != a || p.track == own.track {
            continue;
        }
        others += 1;
        if alt.is_none() {
            alt = Some(i);
        }
    }
    let (Some(alt), Some(info)) = (alt, infos.get(k)) else {
        return;
    };
    let Some(other) = infos.get(alt) else { return };
    let (own_key, other_key) = (info.m.addr, other.m.addr);
    let (radar_key, addr, radar_row, addr_row) =
        match (own_key >= KEY_RADAR_BASE, other_key >= KEY_RADAR_BASE) {
            (true, false) => (own_key, other_key, &info.row, &other.row),
            (false, true) => (other_key, own_key, &other.row, &info.row),
            _ => return,
        };
    if addr & NON_ICAO_BIT != 0 {
        return;
    }
    let near = |i: &PairInfo| {
        let ([x, y], _) = plot_offset(&i.row, &i.m);
        x * x + y * y <= ADOPT_MAX_M * ADOPT_MAX_M
    };
    let agree = others == 1
        && near(info)
        && near(other)
        && adsb_fresh(f, addr, t_ns)
        && match (held_fresh(f, radar_key, t_ns), held_fresh(f, addr, t_ns)) {
            (Some(hr), Some(ha)) => rows_agree(hr, radar_row, ha, addr_row),
            _ => false,
        };
    follow(f, t_ns, radar_key, addr, agree);
}

/// Adds one observation of the pair to the followed pairs: agreeing, it counts once per distinct
/// time (and starts again after [`ADOPT_PAIR_AGE_NS`]); not agreeing, it forgets the pair.
pub(super) fn follow(f: &mut Fusion, t_ns: i64, radar_key: u32, addr: u32, agree: bool) {
    let Some(s) = f.adopt.as_mut() else { return };
    let at = s
        .pairs
        .iter()
        .position(|p| p.radar_key == radar_key && p.addr == addr);
    if !agree {
        if let Some(i) = at {
            s.pairs.swap_remove(i);
        }
        return;
    }
    if let Some(i) = at {
        if let Some(p) = s.pairs.get_mut(i) {
            if t_ns.saturating_sub(p.last_ns) > ADOPT_PAIR_AGE_NS {
                p.n = 1;
                p.first_ns = t_ns;
                p.last_ns = t_ns;
            } else if t_ns > p.last_ns {
                p.n = p.n.saturating_add(1);
                p.last_ns = t_ns;
            }
        }
        return;
    }
    if s.pairs.len() >= ADOPT_PAIRS_MAX {
        s.pairs
            .retain(|p| t_ns.saturating_sub(p.last_ns) <= ADOPT_PAIR_AGE_NS);
    }
    if s.pairs.len() < ADOPT_PAIRS_MAX {
        s.pairs.push(AdoptPair {
            radar_key,
            addr,
            n: 1,
            first_ns: t_ns,
            last_ns: t_ns,
        });
        f.stats.adopt_pairs_peak = f.stats.adopt_pairs_peak.max(s.pairs.len() as u64);
    } else {
        f.stats.adopt_pair_full += 1;
    }
}

/// The end of a bucket at `now_ns`: radar-born tracks whose pair agreed through [`ADOPT_RUN`]
/// plots spanning at least [`ADOPT_MIN_SPAN_NS`] retire into the address track, at the time of the
/// plot that made the third, if the evidence still holds at `now_ns`: not older than
/// [`ADOPT_PAIR_AGE_NS`], the address reported by ADS-B within [`ADOPT_ADSB_AGE_NS`], the two
/// tracks' predicted rows agreeing on code and altitude and within [`ADOPT_MAX_M`] of each other.
/// A track that is no longer live, or an address that no longer has a live track, only drops the
/// pair; so does evidence that no longer holds. A full record leaves the pair for later.
pub(super) fn retire_ready(f: &mut Fusion, now_ns: i64) {
    while let Some(i) = f.adopt.as_ref().and_then(|s| {
        s.pairs.iter().position(|p| {
            p.n >= ADOPT_RUN && p.last_ns.saturating_sub(p.first_ns) >= ADOPT_MIN_SPAN_NS
        })
    }) {
        if f.adopt
            .as_ref()
            .is_some_and(|s| s.log.len() >= ADOPT_LOG_MAX)
        {
            // The record is full: the pair stays, and retires after the consumer has emptied it.
            f.stats.adopt_log_full += 1;
            return;
        }
        let Some(p) = f.adopt.as_mut().map(|s| s.pairs.swap_remove(i)) else {
            return;
        };
        if p.radar_key < KEY_RADAR_BASE
            || !tracker_has_key(&f.tracker, p.addr)
            || !tracker_has_key(&f.tracker, p.radar_key)
        {
            continue;
        }
        if !still_agrees(f, &p, now_ns) {
            f.stats.adopt_retire_refused += 1;
            continue;
        }
        if tracker_retire(&mut f.tracker, p.radar_key) {
            rekey_bookkeeping_retired(f, p.radar_key);
            seen_rekey(&mut f.seen_plots, p.radar_key, p.addr);
            f.stats.adopt_retired += 1;
            record(f, ADOPT_RETIRED, p.radar_key, p.addr, p.last_ns);
        }
    }
}

/// The evidence of a pair at `now_ns`, read again.
fn still_agrees(f: &Fusion, p: &AdoptPair, now_ns: i64) -> bool {
    if now_ns.saturating_sub(p.last_ns) > ADOPT_PAIR_AGE_NS || !adsb_fresh(f, p.addr, now_ns) {
        return false;
    }
    let (Ok((rr, true, _)), Ok((ar, true, _))) = (
        tracker_predict_checked(&f.tracker, p.radar_key, now_ns),
        tracker_predict_checked(&f.tracker, p.addr, now_ns),
    ) else {
        return false;
    };
    let frame = frame_new(f64::from(ar.lat_e7) / 1.0e7, f64::from(ar.lon_e7) / 1.0e7);
    let (x, y) = project(
        &frame,
        f64::from(rr.lat_e7) / 1.0e7,
        f64::from(rr.lon_e7) / 1.0e7,
    );
    x * x + y * y <= ADOPT_MAX_M * ADOPT_MAX_M
        && match (
            held_fresh(f, p.radar_key, now_ns),
            held_fresh(f, p.addr, now_ns),
        ) {
            (Some(hr), Some(ha)) => rows_agree(hr, &rr, ha, &ar),
            _ => false,
        }
}

/// A retired track leaves no entries in the per-key tables.
fn rekey_bookkeeping_retired(f: &mut Fusion, old: u32) {
    let radars = u16::try_from(f.sites.len()).unwrap_or(u16::MAX);
    for map in &mut f.plot_scan {
        for r in 0..radars {
            map.remove(&(old, r));
        }
    }
    for r in 0..radars {
        f.hold_run.remove(&(old, r));
    }
    f.codes.remove(&old);
    if let Some(sp) = f.split.as_mut() {
        sp.table.remove(&old);
        sp.evidence.remove(&old);
        sp.flagged.retain(|&k| k != old);
    }
}
