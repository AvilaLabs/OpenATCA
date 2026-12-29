//! Shell adapter for the first bounded conflict-probe slice.
//!
//! Both forecasts are produced here from the shared `oa-flight` predictor. A trial input is
//! borrowed and evaluated separately; this module never commits it to active flight state.

use oa_airspace::core::conflict_probe::{self, SuaTrajectoryKnots};
pub use oa_airspace::core::conflict_probe::{SuaProbeResult, SuaRefusal, SuaStatus};
use oa_airspace::core::geom::Area;
#[cfg(test)]
use oa_ca::probe::probe_pair;
use oa_ca::probe::{probe_pair_counting_skips, ProbeResult, ProbeTrajectory, NO_PROBE_TIME_MS};
use oa_ca::probe_minima::ProbeMinima;
use oa_flight::trajectory as t;

pub const CONFLICT_PROBE_SCRATCH_BYTES: usize = 102_008;

/// Fixed startup-owned workspace. At 97,896 bytes it holds two bounded route-profile offset sets,
/// their shared pair timeline, two predictor output sets, two aligned SoA trajectories for the
/// pair's merged timeline, two single-flight trajectories for `probe_active_pair`, and the two
/// flights' route leg lengths.
#[repr(C)]
pub struct ConflictProbeScratch {
    offsets_a: [i64; t::MAX_PROFILE_SAMPLES],
    offsets_b: [i64; t::MAX_PROFILE_SAMPLES],
    pair_offsets: [i64; t::MAX_PAIR_PROFILE_SAMPLES],
    samples_a: [t::HorizonOutput; t::MAX_PAIR_PROFILE_SAMPLES],
    samples_b: [t::HorizonOutput; t::MAX_PAIR_PROFILE_SAMPLES],
    trajectory_a: ProbeTrajectory,
    trajectory_b: ProbeTrajectory,
    sampled_a: ProbeTrajectory,
    sampled_b: ProbeTrajectory,
    legs_a: RouteLegs,
    legs_b: RouteLegs,
}
const _: () = assert!(core::mem::size_of::<ConflictProbeScratch>() == CONFLICT_PROBE_SCRATCH_BYTES);

/// One flight's route leg lengths (`oa_flight::trajectory::route_leg_lengths`), computed once when
/// the flight is sampled and read by every pair the flight is in.
#[derive(Clone, Copy)]
pub struct RouteLegs {
    lengths: [f64; t::MAX_ROUTE_POINTS],
    count: usize,
}

/// No leg lengths: the predictor computes them as usual.
pub const EMPTY_ROUTE_LEGS: RouteLegs = RouteLegs {
    lengths: [0.0; t::MAX_ROUTE_POINTS],
    count: 0,
};

impl RouteLegs {
    fn as_slice(&self) -> &[f64] {
        self.lengths.get(..self.count).unwrap_or(&[])
    }
}

/// One flight already sampled for a cycle: its predictor input, its sampled trajectory, and its leg
/// lengths.
#[derive(Clone, Copy)]
pub struct SampledFlight<'a, 'b> {
    pub input: &'a t::TrajectoryIssueInput<'b>,
    pub trajectory: &'a ProbeTrajectory,
    pub legs: &'a RouteLegs,
}

/// An empty trajectory, for fixed tables sized at start.
pub const EMPTY_PROBE_TRAJECTORY: ProbeTrajectory = ProbeTrajectory {
    gufi: [0; 16],
    aircraft_address: 0,
    centre: [0; 4],
    plan_id: [0; 12],
    r95_mm: 0,
    state_ms: 0,
    sample_count: 0,
    no_rvsm: 0,
    coasting: 0,
    reserved_sample_count: [0; 4],
    time_ms: [0; oa_ca::probe::PROBE_MAX_SAMPLES],
    lat_e7: [0; oa_ca::probe::PROBE_MAX_SAMPLES],
    lon_e7: [0; oa_ca::probe::PROBE_MAX_SAMPLES],
    altitude_ft: [t::NO_ALTITUDE_FT; oa_ca::probe::PROBE_MAX_SAMPLES],
};

impl ConflictProbeScratch {
    /// Allocate no memory; construct this once in caller-owned startup storage and reuse it.
    pub const fn new() -> Self {
        const EMPTY_HORIZON: t::HorizonOutput = t::HorizonOutput {
            horizon_ms: 0,
            predicted_time_ms: 0,
            lat_e7: 0,
            lon_e7: 0,
            altitude_ft: t::NO_ALTITUDE_FT,
            groundspeed_mmps: 0,
            flags: 0,
            available: t::Availability::Unavailable,
            refusal: t::Refusal::None,
            reserved: [0; 2],
        };
        Self {
            offsets_a: [0; t::MAX_PROFILE_SAMPLES],
            offsets_b: [0; t::MAX_PROFILE_SAMPLES],
            pair_offsets: [0; t::MAX_PAIR_PROFILE_SAMPLES],
            samples_a: [EMPTY_HORIZON; t::MAX_PAIR_PROFILE_SAMPLES],
            samples_b: [EMPTY_HORIZON; t::MAX_PAIR_PROFILE_SAMPLES],
            trajectory_a: EMPTY_PROBE_TRAJECTORY,
            trajectory_b: EMPTY_PROBE_TRAJECTORY,
            sampled_a: EMPTY_PROBE_TRAJECTORY,
            sampled_b: EMPTY_PROBE_TRAJECTORY,
            legs_a: EMPTY_ROUTE_LEGS,
            legs_b: EMPTY_ROUTE_LEGS,
        }
    }
}

impl Default for ConflictProbeScratch {
    fn default() -> Self {
        Self::new()
    }
}

fn seed_trajectory(input: &t::TrajectoryIssueInput<'_>, output: &mut ProbeTrajectory) {
    output.gufi = input.key.gufi;
    output.aircraft_address = input.key.aircraft_address;
    output.centre = input.key.centre;
    output.plan_id = input.key.plan_id;
    output.state_ms = input.track.state_ms;
    output.sample_count = 0;
    output.no_rvsm = 0;
    output.coasting = 0;
    output.reserved_sample_count = [0; 4];
}

/// A predictor sample is usable when it is available, at the offset asked, at the time that offset
/// gives from the state epoch, and has its reserved bytes clear.
fn horizon_sample_ok(sample: &t::HorizonOutput, offset: i64, state_ms: i64) -> bool {
    sample.available == t::Availability::Available
        && sample.horizon_ms == offset
        && state_ms.checked_add(offset) == Some(sample.predicted_time_ms)
        && sample.reserved == [0; 2]
}

fn fill_trajectory(
    input: &t::TrajectoryIssueInput<'_>,
    offsets: &[i64],
    samples: &[t::HorizonOutput],
    output: &mut ProbeTrajectory,
) -> bool {
    seed_trajectory(input, output);
    if offsets.len() != samples.len()
        || offsets.len() < 2
        || offsets.len() > oa_ca::probe::PROBE_MAX_SAMPLES
    {
        return false;
    }
    for (index, (offset, sample)) in offsets.iter().zip(samples).enumerate() {
        if !horizon_sample_ok(sample, *offset, input.track.state_ms) {
            return false;
        }
        let (Some(time), Some(lat), Some(lon), Some(alt)) = (
            output.time_ms.get_mut(index),
            output.lat_e7.get_mut(index),
            output.lon_e7.get_mut(index),
            output.altitude_ft.get_mut(index),
        ) else {
            return false;
        };
        *time = sample.predicted_time_ms;
        *lat = sample.lat_e7;
        *lon = sample.lon_e7;
        *alt = sample.altitude_ft;
    }
    output.sample_count = match u16::try_from(offsets.len()) {
        Ok(value) => value,
        Err(_) => return false,
    };
    true
}

fn merge_offsets(a: &[i64], b: &[i64], out: &mut [i64]) -> Option<usize> {
    let (mut ai, mut bi, mut count) = (0usize, 0usize, 0usize);
    let mut prior = None;
    while ai < a.len() || bi < b.len() {
        let av = a.get(ai).copied();
        let bv = b.get(bi).copied();
        let next = match (av, bv) {
            (Some(x), Some(y)) if x < y => {
                ai += 1;
                x
            }
            (Some(x), Some(y)) if y < x => {
                bi += 1;
                y
            }
            (Some(x), Some(_)) => {
                ai += 1;
                bi += 1;
                x
            }
            (Some(x), None) => {
                ai += 1;
                x
            }
            (None, Some(y)) => {
                bi += 1;
                y
            }
            (None, None) => return None,
        };
        if prior != Some(next) {
            *out.get_mut(count)? = next;
            count += 1;
            prior = Some(next);
        }
    }
    Some(count)
}

/// The pair sampled together, as the probe first did it: the oracle the sampled-pair path is tested
/// against.
#[cfg(test)]
fn build_pair(
    a: &t::TrajectoryIssueInput<'_>,
    b: &t::TrajectoryIssueInput<'_>,
    scratch: &mut ConflictProbeScratch,
) -> ProbeResult {
    seed_trajectory(a, &mut scratch.trajectory_a);
    seed_trajectory(b, &mut scratch.trajectory_b);
    // This first slice requires one synchronized state epoch. Do not merge equal relative
    // offsets from differently timed tracks: that would compare positions from different times.
    if a.track.state_ms != b.track.state_ms {
        return probe_pair(&scratch.trajectory_a, &scratch.trajectory_b);
    }
    let (a_profile, a_count) = t::trajectory_profile_offsets(a, &mut scratch.offsets_a);
    let (b_profile, b_count) = t::trajectory_profile_offsets(b, &mut scratch.offsets_b);
    if a_profile.eta.refusal != t::Refusal::None || b_profile.eta.refusal != t::Refusal::None {
        return probe_pair(&scratch.trajectory_a, &scratch.trajectory_b);
    }
    let (Some(a_offsets), Some(b_offsets)) = (
        scratch.offsets_a.get(..a_count),
        scratch.offsets_b.get(..b_count),
    ) else {
        return probe_pair(&scratch.trajectory_a, &scratch.trajectory_b);
    };
    let Some(count) = merge_offsets(a_offsets, b_offsets, &mut scratch.pair_offsets) else {
        return probe_pair(&scratch.trajectory_a, &scratch.trajectory_b);
    };
    let Some(offsets) = scratch.pair_offsets.get(..count) else {
        return probe_pair(&scratch.trajectory_a, &scratch.trajectory_b);
    };
    let (Some(samples_a), Some(samples_b)) = (
        scratch.samples_a.get_mut(..count),
        scratch.samples_b.get_mut(..count),
    ) else {
        return probe_pair(&scratch.trajectory_a, &scratch.trajectory_b);
    };
    let output_a = t::issue_trajectory_samples(a, offsets, samples_a);
    let output_b = t::issue_trajectory_samples(b, offsets, samples_b);
    if output_a.eta.refusal != t::Refusal::None
        || output_b.eta.refusal != t::Refusal::None
        || !fill_trajectory(a, offsets, samples_a, &mut scratch.trajectory_a)
        || !fill_trajectory(b, offsets, samples_b, &mut scratch.trajectory_b)
    {
        return probe_pair(&scratch.trajectory_a, &scratch.trajectory_b);
    }
    probe_pair(&scratch.trajectory_a, &scratch.trajectory_b)
}

/// Sample one active flight's route profile into `out`, using the given offset and output
/// workspace. False on any refusal; `out` is then seeded and empty.
fn sample_into(
    input: &t::TrajectoryIssueInput<'_>,
    offsets: &mut [i64],
    samples: &mut [t::HorizonOutput],
    out: &mut ProbeTrajectory,
    legs: &mut RouteLegs,
) -> bool {
    seed_trajectory(input, out);
    legs.count = t::route_leg_lengths(input, &mut legs.lengths).unwrap_or(0);
    let (profile, count) = t::trajectory_profile_offsets(input, offsets);
    if profile.eta.refusal != t::Refusal::None {
        return false;
    }
    let (Some(offsets), Some(samples)) = (offsets.get(..count), samples.get_mut(..count)) else {
        return false;
    };
    let evaluated = t::issue_trajectory_samples_with_legs(input, legs.as_slice(), offsets, samples);
    evaluated.eta.refusal == t::Refusal::None && fill_trajectory(input, offsets, samples, out)
}

/// Which step of [`sample_into`] refuses `input`, in words, or `None` when every step passes. It
/// runs the same steps on heap buffers, for a measurement that wants the reason a flight was not
/// sampled; the probe itself only needs the yes or no.
pub fn sample_failure(input: &t::TrajectoryIssueInput<'_>) -> Option<String> {
    const EMPTY_HORIZON: t::HorizonOutput = t::HorizonOutput {
        horizon_ms: 0,
        predicted_time_ms: 0,
        lat_e7: 0,
        lon_e7: 0,
        altitude_ft: t::NO_ALTITUDE_FT,
        groundspeed_mmps: 0,
        flags: 0,
        available: t::Availability::Unavailable,
        refusal: t::Refusal::None,
        reserved: [0; 2],
    };
    let mut legs = EMPTY_ROUTE_LEGS;
    legs.count = t::route_leg_lengths(input, &mut legs.lengths).unwrap_or(0);
    let mut offsets = vec![0i64; t::MAX_PROFILE_SAMPLES];
    let (profile, count) = t::trajectory_profile_offsets(input, &mut offsets);
    if profile.eta.refusal != t::Refusal::None {
        return Some(format!("profile eta {:?}", profile.eta.refusal));
    }
    let mut samples = vec![EMPTY_HORIZON; t::MAX_PAIR_PROFILE_SAMPLES];
    let (Some(offsets), Some(samples)) = (offsets.get(..count), samples.get_mut(..count)) else {
        return Some("profile sample count over the buffers".to_owned());
    };
    let evaluated = t::issue_trajectory_samples_with_legs(input, legs.as_slice(), offsets, samples);
    if evaluated.eta.refusal != t::Refusal::None {
        return Some(format!("samples eta {:?}", evaluated.eta.refusal));
    }
    if offsets.len() != samples.len() || offsets.len() < 2 {
        return Some(format!("{} samples, fewer than two", offsets.len()));
    }
    if offsets.len() > oa_ca::probe::PROBE_MAX_SAMPLES {
        return Some(format!("{} samples, over the probe's table", offsets.len()));
    }
    for (offset, sample) in offsets.iter().zip(samples.iter()) {
        if sample.available != t::Availability::Available {
            let mut why = String::new();
            for (flag, name) in [
                (t::OUTPUT_OWNER_UNKNOWN, ", owner unknown"),
                (t::OUTPUT_VECTORS_GAP, ", vectors gap in the route"),
                (t::OUTPUT_CLEARANCE_UNAVAILABLE, ", clearance unavailable"),
            ] {
                if sample.flags & flag != 0 {
                    why.push_str(name);
                }
            }
            return Some(format!(
                "a sample is {:?} with refusal {:?}{why}",
                sample.available, sample.refusal
            ));
        }
        if sample.horizon_ms != *offset {
            return Some("a sample is at another offset than asked".to_owned());
        }
        if input.track.state_ms.checked_add(*offset) != Some(sample.predicted_time_ms) {
            return Some("a sample's time is not the state time plus its offset".to_owned());
        }
        if sample.reserved != [0; 2] {
            return Some("a sample has reserved bytes set".to_owned());
        }
    }
    None
}

/// Sample one active flight into a caller-owned trajectory slot (a fixed table entry), so a cycle
/// samples each flight once. False on any refusal.
pub fn sample_active_trajectory_into(
    input: &t::TrajectoryIssueInput<'_>,
    scratch: &mut ConflictProbeScratch,
    out: &mut ProbeTrajectory,
    legs: &mut RouteLegs,
) -> bool {
    sample_into(
        input,
        &mut scratch.offsets_a,
        &mut scratch.samples_a,
        out,
        legs,
    )
}

/// The pair workspace: every scratch field except the two single-flight trajectories.
struct PairBuffers<'s> {
    offsets_a: &'s mut [i64; t::MAX_PROFILE_SAMPLES],
    offsets_b: &'s mut [i64; t::MAX_PROFILE_SAMPLES],
    pair_offsets: &'s mut [i64; t::MAX_PAIR_PROFILE_SAMPLES],
    samples_a: &'s mut [t::HorizonOutput; t::MAX_PAIR_PROFILE_SAMPLES],
    samples_b: &'s mut [t::HorizonOutput; t::MAX_PAIR_PROFILE_SAMPLES],
    trajectory_a: &'s mut ProbeTrajectory,
    trajectory_b: &'s mut ProbeTrajectory,
}

impl ConflictProbeScratch {
    fn pair_buffers(&mut self) -> PairBuffers<'_> {
        PairBuffers {
            offsets_a: &mut self.offsets_a,
            offsets_b: &mut self.offsets_b,
            pair_offsets: &mut self.pair_offsets,
            samples_a: &mut self.samples_a,
            samples_b: &mut self.samples_b,
            trajectory_a: &mut self.trajectory_a,
            trajectory_b: &mut self.trajectory_b,
        }
    }
}

/// The sample time offsets of an already-sampled trajectory, into `out`.
fn own_offsets(trajectory: &ProbeTrajectory, out: &mut [i64]) -> Option<usize> {
    let count = usize::from(trajectory.sample_count);
    for (slot, time) in out.iter_mut().zip(trajectory.time_ms.iter()).take(count) {
        *slot = time.checked_sub(trajectory.state_ms)?;
    }
    (count <= out.len()).then_some(count)
}

/// True when `own`'s sample `index` (within its sample count, never a stale entry past it) is at
/// time `offset` from its state epoch.
fn own_has(own: &ProbeTrajectory, index: usize, offset: i64) -> bool {
    own.time_ms
        .get(..usize::from(own.sample_count))
        .and_then(|times| times.get(index))
        .is_some_and(|time| time.checked_sub(own.state_ms) == Some(offset))
}

/// Fill `out` with `side`'s samples on the merged timeline: its own samples where it has the
/// offset, the predictor's where only the other flight has it (`missing` offsets, evaluated into
/// `results`). Every sample the predictor gives is checked as `fill_trajectory` checks it.
fn fill_merged(
    input: &t::TrajectoryIssueInput<'_>,
    own: &ProbeTrajectory,
    legs: &RouteLegs,
    merged: &[i64],
    missing: &mut [i64],
    results: &mut [t::HorizonOutput],
    out: &mut ProbeTrajectory,
) -> bool {
    seed_trajectory(input, out);
    let state_ms = own.state_ms;
    let (mut next_own, mut missing_count) = (0usize, 0usize);
    for offset in merged {
        if own_has(own, next_own, *offset) {
            next_own += 1;
        } else {
            let Some(slot) = missing.get_mut(missing_count) else {
                return false;
            };
            *slot = *offset;
            missing_count += 1;
        }
    }
    let (Some(missing), Some(results)) = (
        missing.get(..missing_count),
        results.get_mut(..missing_count),
    ) else {
        return false;
    };
    if missing_count > 0
        && t::issue_trajectory_samples_with_legs(input, legs.as_slice(), missing, results)
            .eta
            .refusal
            != t::Refusal::None
    {
        return false;
    }
    let (mut next_own, mut next_result) = (0usize, 0usize);
    for (index, offset) in merged.iter().enumerate() {
        let (time, lat, lon, alt) = if own_has(own, next_own, *offset) {
            let picked = (
                own.time_ms.get(next_own),
                own.lat_e7.get(next_own),
                own.lon_e7.get(next_own),
                own.altitude_ft.get(next_own),
            );
            next_own += 1;
            let (Some(time), Some(lat), Some(lon), Some(alt)) = picked else {
                return false;
            };
            (*time, *lat, *lon, *alt)
        } else {
            let Some(sample) = results.get(next_result) else {
                return false;
            };
            next_result += 1;
            if !horizon_sample_ok(sample, *offset, state_ms) {
                return false;
            }
            (
                sample.predicted_time_ms,
                sample.lat_e7,
                sample.lon_e7,
                sample.altitude_ft,
            )
        };
        let (Some(t_out), Some(lat_out), Some(lon_out), Some(alt_out)) = (
            out.time_ms.get_mut(index),
            out.lat_e7.get_mut(index),
            out.lon_e7.get_mut(index),
            out.altitude_ft.get_mut(index),
        ) else {
            return false;
        };
        *t_out = time;
        *lat_out = lat;
        *lon_out = lon;
        *alt_out = alt;
    }
    out.sample_count = match u16::try_from(merged.len()) {
        Ok(value) => value,
        Err(_) => return false,
    };
    true
}

/// Put both flights' samples on their common time axis, in the buffers' two trajectories. `None`,
/// with the two not to be used, when they have none or a sample cannot be had.
fn merge_sampled(
    a: SampledFlight<'_, '_>,
    b: SampledFlight<'_, '_>,
    buffers: &mut PairBuffers<'_>,
) -> Option<()> {
    // One synchronized state epoch, as `build_pair` requires.
    if a.input.track.state_ms != b.input.track.state_ms {
        return None;
    }
    let a_count = own_offsets(a.trajectory, &mut buffers.offsets_a[..])?;
    let b_count = own_offsets(b.trajectory, &mut buffers.offsets_b[..])?;
    let count = merge_offsets(
        buffers.offsets_a.get(..a_count)?,
        buffers.offsets_b.get(..b_count)?,
        buffers.pair_offsets,
    )?;
    let merged = buffers.pair_offsets.get(..count)?;
    (fill_merged(
        a.input,
        a.trajectory,
        a.legs,
        merged,
        &mut buffers.offsets_a[..],
        &mut buffers.samples_a[..],
        buffers.trajectory_a,
    ) && fill_merged(
        b.input,
        b.trajectory,
        b.legs,
        merged,
        &mut buffers.offsets_b[..],
        &mut buffers.samples_b[..],
        buffers.trajectory_b,
    ))
    .then_some(())
}

fn probe_sampled(
    a: SampledFlight<'_, '_>,
    b: SampledFlight<'_, '_>,
    minima: &ProbeMinima<'_>,
    mut buffers: PairBuffers<'_>,
) -> (ProbeResult, usize) {
    if merge_sampled(a, b, &mut buffers).is_none() {
        // A refused merge compares empty trajectories, which the probe refuses, as `build_pair` does.
        seed_trajectory(a.input, buffers.trajectory_a);
        seed_trajectory(b.input, buffers.trajectory_b);
    }
    // The merged pair keeps each flight's position radius, as the sampled flight holds it.
    buffers.trajectory_a.r95_mm = a.trajectory.r95_mm;
    buffers.trajectory_b.r95_mm = b.trajectory.r95_mm;
    buffers.trajectory_a.no_rvsm = a.trajectory.no_rvsm;
    buffers.trajectory_b.no_rvsm = b.trajectory.no_rvsm;
    buffers.trajectory_a.coasting = a.trajectory.coasting;
    buffers.trajectory_b.coasting = b.trajectory.coasting;
    probe_pair_counting_skips(buffers.trajectory_a, buffers.trajectory_b, minima)
}

/// Compare two flights already sampled once each (`sample_active_trajectory_into`). The flights'
/// samples are put on their common time axis: a sample both flights have is reused, and only the
/// route vertices one flight alone has are evaluated by the predictor for the other. The result
/// equals the pair sampled together (`build_pair`, kept as the test oracle). The vertical minimum
/// is 1,000 ft everywhere.
pub fn probe_sampled_pair(
    a: SampledFlight<'_, '_>,
    b: SampledFlight<'_, '_>,
    scratch: &mut ConflictProbeScratch,
) -> ProbeResult {
    probe_sampled(a, b, &ProbeMinima::UNIFORM, scratch.pair_buffers()).0
}

/// [`probe_sampled_pair`] by the session's vertical minima, and how many segments the probe
/// skipped, for charging the cycle's work.
pub fn probe_sampled_pair_counting_skips(
    a: SampledFlight<'_, '_>,
    b: SampledFlight<'_, '_>,
    minima: &ProbeMinima<'_>,
    scratch: &mut ConflictProbeScratch,
) -> (ProbeResult, usize) {
    probe_sampled(a, b, minima, scratch.pair_buffers())
}

/// Sample both active plans once, then compare them on their common 30-second/route-vertex time
/// axis (`probe_sampled_pair`). A plan that cannot be sampled makes the pair refused, as an empty
/// pair is. The caller supplies one startup-owned scratch value.
pub fn probe_active_pair(
    a: &t::TrajectoryIssueInput<'_>,
    b: &t::TrajectoryIssueInput<'_>,
    scratch: &mut ConflictProbeScratch,
) -> ProbeResult {
    // A flight that cannot be sampled leaves its trajectory seeded and empty, which the probe
    // refuses as it refuses any empty pair.
    sample_into(
        a,
        &mut scratch.offsets_a,
        &mut scratch.samples_a,
        &mut scratch.sampled_a,
        &mut scratch.legs_a,
    );
    sample_into(
        b,
        &mut scratch.offsets_b,
        &mut scratch.samples_b,
        &mut scratch.sampled_b,
        &mut scratch.legs_b,
    );
    let ConflictProbeScratch {
        sampled_a: trajectory_of_a,
        sampled_b: trajectory_of_b,
        legs_a,
        legs_b,
        offsets_a,
        offsets_b,
        pair_offsets,
        samples_a,
        samples_b,
        trajectory_a,
        trajectory_b,
    } = scratch;
    probe_sampled(
        SampledFlight {
            input: a,
            trajectory: trajectory_of_a,
            legs: legs_a,
        },
        SampledFlight {
            input: b,
            trajectory: trajectory_of_b,
            legs: legs_b,
        },
        &ProbeMinima::UNIFORM,
        PairBuffers {
            offsets_a,
            offsets_b,
            pair_offsets,
            samples_a,
            samples_b,
            trajectory_a,
            trajectory_b,
        },
    )
    .0
}

/// `probe_active_pair`, the same pair solved in every segment, and how many segments the first
/// skipped. The pair's merged trajectories are left in the scratch by the first call.
#[cfg(test)]
pub(crate) fn probe_active_pair_against_unskipped(
    a: &t::TrajectoryIssueInput<'_>,
    b: &t::TrajectoryIssueInput<'_>,
    scratch: &mut ConflictProbeScratch,
) -> (ProbeResult, ProbeResult, usize) {
    let skipping = probe_active_pair(a, b, scratch);
    let uniform = &ProbeMinima::UNIFORM;
    let (merged_a, merged_b) = merged_pair(scratch);
    let (_, skipped) = probe_pair_counting_skips(merged_a, merged_b, uniform);
    let unskipped = oa_ca::probe::probe_pair_unskipped(merged_a, merged_b, uniform);
    (skipping, unskipped, skipped)
}

/// The merged trajectories the last pair probe compared, for measuring the probe alone.
#[cfg(test)]
pub(crate) fn merged_pair(scratch: &ConflictProbeScratch) -> (&ProbeTrajectory, &ProbeTrajectory) {
    (&scratch.trajectory_a, &scratch.trajectory_b)
}

/// Evaluate a detached amendment for `trial_side` (0 or 1) against the other active plan.
/// `active_a` and `active_b` are never mutated or replaced by the candidate.
pub fn probe_trial_plan(
    active_a: &t::TrajectoryIssueInput<'_>,
    active_b: &t::TrajectoryIssueInput<'_>,
    trial_side: u8,
    trial: &t::TrajectoryIssueInput<'_>,
    scratch: &mut ConflictProbeScratch,
) -> Option<ProbeResult> {
    match trial_side {
        0 => {
            if trial.track != active_a.track
                || trial.key.gufi != active_a.key.gufi
                || trial.key.aircraft_address != active_a.key.aircraft_address
                || trial.key.centre != active_a.key.centre
                || trial.cutoff_ms != active_a.cutoff_ms
                || trial.owner != active_a.owner
                || trial.clearance != active_a.clearance
                || trial.eta_target != active_a.eta_target
                || trial.max_track_age_ms != active_a.max_track_age_ms
            {
                return None;
            }
            Some(probe_active_pair(trial, active_b, scratch))
        }
        1 => {
            if trial.track != active_b.track
                || trial.key.gufi != active_b.key.gufi
                || trial.key.aircraft_address != active_b.key.aircraft_address
                || trial.key.centre != active_b.key.centre
                || trial.cutoff_ms != active_b.cutoff_ms
                || trial.owner != active_b.owner
                || trial.clearance != active_b.clearance
                || trial.eta_target != active_b.eta_target
                || trial.max_track_age_ms != active_b.max_track_age_ms
            {
                return None;
            }
            Some(probe_active_pair(active_a, trial, scratch))
        }
        _ => None,
    }
}

/// Preserve a stable sentinel for display adapters that need an unavailable row without a probe.
pub const NO_CONFLICT_PROBE_TIME_MS: i64 = NO_PROBE_TIME_MS;

/// Generate and evaluate one active route profile using caller-owned startup storage.
pub fn sample_active_trajectory<'a>(
    input: &t::TrajectoryIssueInput<'_>,
    scratch: &'a mut ConflictProbeScratch,
) -> Option<&'a ProbeTrajectory> {
    seed_trajectory(input, &mut scratch.trajectory_a);
    let (profile, count) = t::trajectory_profile_offsets(input, &mut scratch.offsets_a);
    if profile.eta.refusal != t::Refusal::None {
        return None;
    }
    let offsets = scratch.offsets_a.get(..count)?;
    let samples = scratch.samples_a.get_mut(..count)?;
    let evaluated = t::issue_trajectory_samples(input, offsets, samples);
    if evaluated.eta.refusal != t::Refusal::None
        || !fill_trajectory(input, offsets, samples, &mut scratch.trajectory_a)
    {
        return None;
    }
    Some(&scratch.trajectory_a)
}

/// Adapt the shared predictor value into the airspace core's plain SoA knot view.
pub fn probe_sua(
    trajectory: &ProbeTrajectory,
    area: &Area,
    schedule_known: bool,
    active_start_ms: i64,
    active_end_ms: i64,
    floor_msl_ft: i32,
    ceiling_msl_ft: i32,
) -> SuaProbeResult {
    probe_sua_bands(
        trajectory,
        area,
        (schedule_known, active_start_ms, active_end_ms),
        (floor_msl_ft, floor_msl_ft),
        (ceiling_msl_ft, ceiling_msl_ft),
    )
}

/// [`probe_sua`] with each limit an interval of MSL feet (low end, high end).
pub fn probe_sua_bands(
    trajectory: &ProbeTrajectory,
    area: &Area,
    schedule: (bool, i64, i64),
    floor_msl_ft: (i32, i32),
    ceiling_msl_ft: (i32, i32),
) -> SuaProbeResult {
    // The volume probe's reserved bytes are all of ours, so a byte set in either is refused there.
    let mut reserved = [0; 6];
    for (out, byte) in reserved.iter_mut().zip(trajectory.reserved_sample_count) {
        *out = byte;
    }
    let knots = SuaTrajectoryKnots {
        state_ms: trajectory.state_ms,
        sample_count: trajectory.sample_count,
        reserved_sample_count: reserved,
        time_ms: trajectory.time_ms,
        lat_e7: trajectory.lat_e7,
        lon_e7: trajectory.lon_e7,
        altitude_msl_ft: trajectory.altitude_ft,
    };
    conflict_probe::probe_sua_bands(&knots, area, schedule, floor_msl_ft, ceiling_msl_ft)
}

#[cfg(test)]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::too_many_arguments
    )]

    use super::*;
    use oa_flight::trajectory::*;

    fn fix() -> FixIdentity {
        FixIdentity {
            ident: RouteIdentifier {
                len: 3,
                bytes: *b"FIX\0\0\0\0\0\0\0\0\0",
            },
            region: *b"US\0\0",
            scope: RouteIdentifier {
                len: 3,
                bytes: *b"ZAU\0\0\0\0\0\0\0\0\0",
            },
            class: 1,
        }
    }

    fn issue<'a>(
        addr: u32,
        gufi_byte: u8,
        plan: [u8; 12],
        lon_e7: i32,
        _route_end_e7: i32,
        altitude_ft: i32,
        vertical_rate_fpm: i32,
        points: &'a [RoutePoint],
    ) -> TrajectoryIssueInput<'a> {
        let key = FlightKey {
            gufi: [gufi_byte; 16],
            aircraft_address: addr,
            centre: *b"KZNY",
            plan_id: plan,
        };
        let fix = fix();
        TrajectoryIssueInput {
            key,
            route: RouteProvenance {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 1,
                payload_sha256: [7; 32],
                key,
                reserved: [0; 4],
            },
            cutoff_ms: 1_000_000,
            max_track_age_ms: 5_000,
            owner: OwnerProvenance {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 4,
                owner_unit: *b"ZAU1\0\0\0\0",
                owner_state: OwnerState::Known,
                reserved: [0; 7],
            },
            route_cursor: Some(ActiveRouteCursor {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 2,
                route_payload_sha256: [7; 32],
                key,
                next_fix: fix,
                reserved: [0; 5],
            }),
            track: CurrentTrack {
                state_ms: 1_000_000,
                newest_source_ms: 999_000,
                available_ms: 1_000_000,
                message_id: 3,
                aircraft_address: addr,
                lat_e7: 0,
                lon_e7,
                altitude_ft,
                vertical_rate_fpm,
                groundspeed_mmps: 100_000,
            },
            clearance: Clearance {
                source_ms: 999_000,
                available_ms: 999_500,
                message_id: 5,
                min_altitude_ft: 0,
                max_altitude_ft: 40_000,
                altitude_at_fix_ft: NO_ALTITUDE_FT,
                form: ClearanceForm::Window,
                reserved: [0; 3],
            },
            eta_target: EtaTarget {
                present: false,
                fix,
            },
            points,
        }
    }

    fn point(lon_e7: i32) -> RoutePoint {
        RoutePoint {
            lat_e7: 0,
            lon_e7,
            min_altitude_ft: NO_ALTITUDE_FT,
            max_altitude_ft: NO_ALTITUDE_FT,
            min_speed_mmps: NO_SPEED_MMPS,
            max_speed_mmps: NO_SPEED_MMPS,
            fix: fix(),
            altitude_constraint_kind: AltitudeConstraintKind::None,
            speed_constraint_kind: SpeedConstraintKind::None,
            geometry: PathGeometry::GreatCircleLeg,
            speed_reference: SpeedReference::GroundSpeed,
            reserved: [0; 1],
        }
    }

    // REQ: OA-ENC-023
    #[test]
    fn shared_predictor_adapter_detects_converging_and_diverging_pairs() {
        let pa = [point(200_000_000)];
        let pb = [point(-200_000_000)];
        let a = issue(1, 1, *b"PLAN-A\0\0\0\0\0\0", 0, 200_000_000, 10_000, 0, &pa);
        let b = issue(
            2,
            2,
            *b"PLAN-B\0\0\0\0\0\0",
            2_000_000,
            -200_000_000,
            10_000,
            0,
            &pb,
        );
        let mut scratch = ConflictProbeScratch::new();
        let converging = probe_active_pair(&a, &b, &mut scratch);
        assert_eq!(converging.status, oa_ca::probe::ProbeStatus::Loss);
        assert_ne!(converging.cpa_ms, NO_PROBE_TIME_MS);

        let pb_out = [point(202_000_000)];
        let b_out = issue(
            2,
            2,
            *b"PLAN-B\0\0\0\0\0\0",
            2_000_000,
            202_000_000,
            10_000,
            0,
            &pb_out,
        );
        let diverging = probe_active_pair(&a, &b_out, &mut scratch);
        assert_eq!(diverging.status, oa_ca::probe::ProbeStatus::Clear);
        assert_ne!(diverging.cpa_ms, NO_PROBE_TIME_MS);
    }

    // REQ: OA-ENC-023
    #[test]
    fn detached_trial_can_resolve_or_create_without_mutating_active_inputs() {
        let pa = [point(200_000_000)];
        let pb = [point(-200_000_000)];
        let a = issue(1, 1, *b"PLAN-A\0\0\0\0\0\0", 0, 200_000_000, 10_000, 0, &pa);
        let b = issue(
            2,
            2,
            *b"PLAN-B\0\0\0\0\0\0",
            2_000_000,
            -200_000_000,
            10_000,
            0,
            &pb,
        );
        let trial_a_points = [point(-200_000_000)];
        let trial_a = issue(
            1,
            1,
            *b"TRIAL-A\0\0\0\0\0",
            0,
            -200_000_000,
            10_000,
            0,
            &trial_a_points,
        );
        let mut scratch = ConflictProbeScratch::new();
        let active_a_before = a.track;
        let resolved =
            probe_trial_plan(&a, &b, 0, &trial_a, &mut scratch).expect("valid detached trial");
        assert_eq!(resolved.status, oa_ca::probe::ProbeStatus::Clear);
        assert_eq!(a.track, active_a_before);

        let p_div_a = [point(200_000_000)];
        let p_div_b = [point(202_000_000)];
        let div_a = issue(
            1,
            1,
            *b"PLAN-A\0\0\0\0\0\0",
            0,
            200_000_000,
            10_000,
            0,
            &p_div_a,
        );
        let div_b = issue(
            2,
            2,
            *b"PLAN-B\0\0\0\0\0\0",
            2_000_000,
            202_000_000,
            10_000,
            0,
            &p_div_b,
        );
        let trial_b_points = [point(-200_000_000)];
        let trial_b = issue(
            2,
            2,
            *b"TRIAL-B\0\0\0\0\0",
            2_000_000,
            -200_000_000,
            10_000,
            0,
            &trial_b_points,
        );
        let created = probe_trial_plan(&div_a, &div_b, 1, &trial_b, &mut scratch)
            .expect("valid detached trial");
        assert_eq!(created.status, oa_ca::probe::ProbeStatus::Loss);
    }

    // REQ: OA-ENC-023
    #[test]
    fn pair_timeline_contains_both_flights_route_vertices() {
        let a_corner = point(1_000_000);
        let mut a_end = point(10_000_000);
        a_end.lat_e7 = 10_000_000;
        a_end.fix.ident.bytes = *b"END\0\0\0\0\0\0\0\0\0";
        let b_corner = point(2_000_000);
        let mut b_end = point(10_000_000);
        b_end.lat_e7 = 10_000_000;
        b_end.fix.ident.bytes = *b"END\0\0\0\0\0\0\0\0\0";
        let a_points = [a_corner, a_end];
        let b_points = [b_corner, b_end];
        let a = issue(1, 1, *b"PLAN-A\0\0\0\0\0\0", 0, 0, 10_000, 0, &a_points);
        let b = issue(2, 2, *b"PLAN-B\0\0\0\0\0\0", 0, 0, 10_000, 0, &b_points);
        let mut scratch = ConflictProbeScratch::new();

        let result = probe_active_pair(&a, &b, &mut scratch);

        assert_ne!(result.status, oa_ca::probe::ProbeStatus::Unavailable);
        let count = usize::from(scratch.trajectory_a.sample_count);
        let times = scratch.trajectory_a.time_ms.get(..count).unwrap();
        assert!(times
            .iter()
            .any(|time| (time - 1_000_000 - 111_195).abs() <= 5));
        assert!(times
            .iter()
            .any(|time| (time - 1_000_000 - 222_390).abs() <= 5));
        assert_eq!(
            scratch.trajectory_a.time_ms.get(..count),
            scratch.trajectory_b.time_ms.get(..count)
        );
    }

    // REQ: OA-ENC-023
    #[test]
    fn pair_refuses_different_track_epochs_without_relative_offset_alignment() {
        let points_a = [point(200_000_000)];
        let points_b = [point(200_000_000)];
        let a = issue(
            1,
            1,
            *b"PLAN-A\0\0\0\0\0\0",
            0,
            200_000_000,
            10_000,
            0,
            &points_a,
        );
        let mut b = issue(
            2,
            2,
            *b"PLAN-B\0\0\0\0\0\0",
            0,
            200_000_000,
            10_000,
            0,
            &points_b,
        );
        b.track.state_ms += 1_000;
        b.track.available_ms += 1_000;
        let mut scratch = ConflictProbeScratch::new();

        let result = probe_active_pair(&a, &b, &mut scratch);

        assert_eq!(result.status, oa_ca::probe::ProbeStatus::Unavailable);
        assert_eq!(result.refusal, oa_ca::probe::ProbeRefusal::InvalidTimeAxis);
    }

    // REQ: OA-ENC-023
    #[test]
    fn sua_requires_known_schedule_detects_entry_and_refuses_subgrid_crossing() {
        let crossing_ring = [
            (-100_000, 3_900_000),
            (-100_000, 4_200_000),
            (100_000, 4_200_000),
            (100_000, 3_900_000),
        ];
        let crossing_rings: [&[(i32, i32)]; 1] = [&crossing_ring];
        let crossing_area = oa_airspace::core::geom::build_area_e7(&crossing_rings, 0.0)
            .expect("small synthetic crossing polygon");
        let points = [point(200_000_000)];
        let input = issue(
            1,
            1,
            *b"PLAN-A\0\0\0\0\0\0",
            0,
            200_000_000,
            10_000,
            0,
            &points,
        );
        let mut scratch = ConflictProbeScratch::new();
        let trajectory =
            sample_active_trajectory(&input, &mut scratch).expect("valid shared route profile");
        let inside = probe_sua(
            trajectory,
            &crossing_area,
            true,
            1_000_000,
            2_200_000,
            9_000,
            11_000,
        );
        assert_eq!(inside.status, SuaStatus::Entry);
        assert!(inside.entry_ms > 1_300_000 && inside.entry_ms < 1_600_000);

        // The polygon library does not define boundary containment. A profile whose sampled
        // point quantizes onto an exact edge must not be reported as an unambiguous Entry.
        let mut boundary = *trajectory;
        for latitude in boundary
            .lat_e7
            .iter_mut()
            .take(usize::from(boundary.sample_count))
        {
            *latitude = -100_000;
        }
        let boundary_result = probe_sua(
            &boundary,
            &crossing_area,
            true,
            1_000_000,
            2_200_000,
            9_000,
            11_000,
        );
        assert_eq!(boundary_result.status, SuaStatus::Unavailable);
        assert_eq!(boundary_result.refusal, SuaRefusal::UnsampledPossibleEntry);

        // A partial timeline cannot certify an active schedule after its last knot as Clear.
        let mut truncated = *trajectory;
        truncated.sample_count = 2;
        truncated.time_ms[1] = truncated.state_ms + 30_000;
        let after_tail = probe_sua(
            &truncated,
            &crossing_area,
            true,
            1_040_000,
            1_050_000,
            9_000,
            11_000,
        );
        assert_eq!(after_tail.status, SuaStatus::Unavailable);
        assert_eq!(after_tail.refusal, SuaRefusal::InvalidWindow);

        let mut wide_gap = *trajectory;
        wide_gap.sample_count = 2;
        wide_gap.time_ms[1] = wide_gap.state_ms + 1_200_000;
        let gap_result = probe_sua(
            &wide_gap,
            &crossing_area,
            true,
            1_000_000,
            1_010_000,
            9_000,
            11_000,
        );
        assert_eq!(gap_result.status, SuaStatus::Unavailable);
        assert_eq!(gap_result.refusal, SuaRefusal::InvalidWindow);

        let mut no_segments = truncated;
        no_segments.sample_count = 1;
        let no_segment_result = probe_sua(
            &no_segments,
            &crossing_area,
            true,
            1_000_000,
            1_010_000,
            9_000,
            11_000,
        );
        assert_eq!(no_segment_result.status, SuaStatus::Unavailable);
        assert_eq!(no_segment_result.refusal, SuaRefusal::InvalidWindow);

        // A sub-grid polygon is crossed between two profile samples. It is deliberately not
        // claimed Clear or assigned a fabricated entry time; finer crossing localization is
        // outside this first slice.
        let narrow_ring = [
            (-100_000, 3_999_950),
            (-100_000, 4_000_050),
            (100_000, 4_000_050),
            (100_000, 3_999_950),
        ];
        let narrow_rings: [&[(i32, i32)]; 1] = [&narrow_ring];
        let narrow_area = oa_airspace::core::geom::build_area_e7(&narrow_rings, 0.0)
            .expect("small synthetic sub-grid polygon");
        let narrow = probe_sua(
            trajectory,
            &narrow_area,
            true,
            1_000_000,
            2_200_000,
            9_000,
            11_000,
        );
        assert_eq!(narrow.status, SuaStatus::Unavailable);
        assert_eq!(narrow.refusal, SuaRefusal::UnsampledPossibleEntry);

        let distant_ring = [
            (-100_000, 100_000_000),
            (-100_000, 101_000_000),
            (100_000, 101_000_000),
            (100_000, 100_000_000),
        ];
        let distant_rings: [&[(i32, i32)]; 1] = [&distant_ring];
        let distant_area = oa_airspace::core::geom::build_area_e7(&distant_rings, 0.0)
            .expect("small synthetic distant polygon");
        let far_outside = probe_sua(
            trajectory,
            &distant_area,
            true,
            1_000_000,
            2_200_000,
            9_000,
            11_000,
        );
        assert_eq!(far_outside.status, SuaStatus::Clear);

        let area = crossing_area;
        let outside = probe_sua(trajectory, &area, true, 2_300_000, 2_500_000, 9_000, 11_000);
        assert_eq!(outside.status, SuaStatus::Clear);
        let unknown = probe_sua(
            trajectory, &area, false, 1_000_000, 1_500_000, 9_000, 11_000,
        );
        assert_eq!(unknown.status, SuaStatus::Unavailable);
        assert_eq!(unknown.refusal, SuaRefusal::UnknownSchedule);
    }

    // REQ: OA-ENC-023
    #[test]
    fn vertical_only_conflict_is_reported_by_shared_predictor_adapter() {
        let pa = [point(200_000_000)];
        let pb = [point(200_000_000)];
        let a = issue(1, 1, *b"PLAN-A\0\0\0\0\0\0", 0, 200_000_000, 10_000, 0, &pa);
        let b = issue(
            2,
            2,
            *b"PLAN-B\0\0\0\0\0\0",
            100_000,
            200_000_000,
            12_000,
            -600,
            &pb,
        );
        let mut scratch = ConflictProbeScratch::new();
        let out = probe_active_pair(&a, &b, &mut scratch);
        assert_eq!(out.status, oa_ca::probe::ProbeStatus::Loss);
    }

    // The pair comparison on flights sampled once each is bit-identical to sampling the pair on
    // its merged timeline: the same result, and the same merged trajectories, on random pairs,
    // most with route vertices that differ between the two flights.
    // REQ: OA-REG-073
    #[test]
    fn a_pair_of_sampled_flights_equals_the_pair_sampled_together_on_random_pairs() {
        let mut state = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move |low: i64, high: i64| -> i64 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            low + i64::try_from((state >> 33) % u64::try_from(high - low + 1).unwrap()).unwrap()
        };
        let (mut with_vertices, mut losses, mut compared) = (0, 0, 0);
        for round in 0..300u32 {
            let mut routes = [[point(0); 7]; 2];
            let mut lengths = [0usize; 2];
            for side in 0..2 {
                lengths[side] = usize::try_from(next(1, 6)).unwrap();
                // Side 0 flies east from near 0, side 1 west from near 3 million: they meet.
                let mut lon = if side == 0 { 600_000i64 } else { 2_400_000i64 };
                for (index, slot) in routes[side].iter_mut().enumerate().take(lengths[side]) {
                    let step = next(300_000, 1_500_000);
                    lon = if side == 0 { lon + step } else { lon - step };
                    let mut vertex = point(i32::try_from(lon).unwrap());
                    vertex.lat_e7 = i32::try_from(next(-100_000, 100_000)).unwrap();
                    vertex.fix.ident.bytes[0] = b'A' + u8::try_from(index).unwrap();
                    vertex.fix.ident.bytes[1] = b'0' + u8::try_from(side).unwrap();
                    *slot = vertex;
                }
                // Every route ends beyond the 20-minute horizon, as a route must to be sampled.
                let mut end = point(if side == 0 { 200_000_000 } else { -200_000_000 });
                end.fix.ident.bytes[0] = b'Z';
                routes[side][lengths[side]] = end;
                lengths[side] += 1;
            }
            let a_route = &routes[0][..lengths[0]];
            let b_route = &routes[1][..lengths[1]];
            let mut a = issue(
                1,
                1,
                *b"PLAN-A\0\0\0\0\0\0",
                i32::try_from(next(0, 400_000)).unwrap(),
                0,
                10_000,
                0,
                a_route,
            );
            let mut b = issue(
                2,
                2,
                *b"PLAN-B\0\0\0\0\0\0",
                i32::try_from(next(2_500_000, 3_500_000)).unwrap(),
                0,
                i32::try_from(10_000 + next(-900, 900)).unwrap(),
                0,
                b_route,
            );
            a.track.lat_e7 = i32::try_from(next(-300_000, 300_000)).unwrap();
            b.track.lat_e7 = i32::try_from(next(-300_000, 300_000)).unwrap();
            a.route_cursor.as_mut().unwrap().next_fix = a_route[0].fix;
            b.route_cursor.as_mut().unwrap().next_fix = b_route[0].fix;
            if round % 7 == 0 {
                b.track.state_ms += 1_000;
            }
            let mut together = ConflictProbeScratch::new();
            let mut sampled = ConflictProbeScratch::new();
            let mut table = [EMPTY_PROBE_TRAJECTORY; 2];
            let expected = build_pair(&a, &b, &mut together);
            let mut legs = [EMPTY_ROUTE_LEGS; 2];
            let ok_a = sample_active_trajectory_into(&a, &mut sampled, &mut table[0], &mut legs[0]);
            let ok_b = sample_active_trajectory_into(&b, &mut sampled, &mut table[1], &mut legs[1]);
            if !(ok_a && ok_b) {
                continue;
            }
            let (first, second) = table.split_at_mut(1);
            let actual = probe_sampled_pair(
                SampledFlight {
                    input: &a,
                    trajectory: &first[0],
                    legs: &legs[0],
                },
                SampledFlight {
                    input: &b,
                    trajectory: &second[0],
                    legs: &legs[1],
                },
                &mut sampled,
            );
            assert_eq!(actual, expected, "round {round}");
            assert_eq!(sampled.trajectory_a, together.trajectory_a, "round {round}");
            assert_eq!(sampled.trajectory_b, together.trajectory_b, "round {round}");
            let mut wrapper = ConflictProbeScratch::new();
            assert_eq!(
                probe_active_pair(&a, &b, &mut wrapper),
                expected,
                "round {round}"
            );
            compared += 1;
            with_vertices += usize::from(sampled.trajectory_a.sample_count > 41);
            losses += usize::from(expected.status == oa_ca::probe::ProbeStatus::Loss);
        }
        assert!(compared >= 200, "{compared}");
        assert!(with_vertices >= 150, "{with_vertices}");
        assert!(losses >= 20, "{losses}");
    }

    // A sample past the trajectory's count is stale table data and is never read as its own.
    // REQ: OA-REG-073
    #[test]
    fn a_stale_entry_past_the_sample_count_is_not_the_flights_sample() {
        let mut trajectory = EMPTY_PROBE_TRAJECTORY;
        trajectory.state_ms = 1_000_000;
        trajectory.sample_count = 2;
        trajectory.time_ms[0] = 1_000_000;
        trajectory.time_ms[1] = 1_030_000;
        trajectory.time_ms[2] = 1_060_000;
        assert!(own_has(&trajectory, 0, 0));
        assert!(own_has(&trajectory, 1, 30_000));
        assert!(!own_has(&trajectory, 1, 0));
        assert!(!own_has(&trajectory, 2, 60_000));
        assert!(!own_has(&trajectory, 3_000, 0));
    }

    // Each way a predictor sample can be unusable refuses it, and only that.
    // REQ: OA-REG-073
    #[test]
    fn a_predictor_sample_is_usable_only_when_every_check_holds() {
        let good = t::HorizonOutput {
            horizon_ms: 30_000,
            predicted_time_ms: 1_030_000,
            lat_e7: 1,
            lon_e7: 2,
            altitude_ft: 3,
            groundspeed_mmps: 4,
            flags: 0,
            available: t::Availability::Available,
            refusal: t::Refusal::None,
            reserved: [0; 2],
        };
        assert!(horizon_sample_ok(&good, 30_000, 1_000_000));
        let unavailable = t::HorizonOutput {
            available: t::Availability::Unavailable,
            ..good
        };
        let wrong_horizon = t::HorizonOutput {
            horizon_ms: 60_000,
            ..good
        };
        let wrong_time = t::HorizonOutput {
            predicted_time_ms: 1_030_001,
            ..good
        };
        let reserved = t::HorizonOutput {
            reserved: [0, 1],
            ..good
        };
        for bad in [unavailable, wrong_horizon, wrong_time, reserved] {
            assert!(!horizon_sample_ok(&bad, 30_000, 1_000_000));
        }
        // An offset that overflows the state epoch is refused, not wrapped.
        assert!(!horizon_sample_ok(&good, i64::MAX, 1));
    }

    // A flight that cannot be sampled (its route ends inside the horizon) makes the pair what it
    // always was, not a result built from the half-filled table.
    // REQ: OA-REG-073
    #[test]
    fn a_pair_with_an_unsampleable_flight_is_what_the_pair_probe_always_gave() {
        let short_route = [point(1_000_000)];
        let mut end = point(200_000_000);
        end.fix.ident.bytes[0] = b'Z';
        let long_route = [end];
        let mut a = issue(1, 1, *b"PLAN-A\0\0\0\0\0\0", 0, 0, 10_000, 0, &short_route);
        let mut b = issue(
            2,
            2,
            *b"PLAN-B\0\0\0\0\0\0",
            3_000_000,
            0,
            10_000,
            0,
            &long_route,
        );
        a.route_cursor.as_mut().unwrap().next_fix = short_route[0].fix;
        b.route_cursor.as_mut().unwrap().next_fix = long_route[0].fix;
        let mut scratch = ConflictProbeScratch::new();
        let mut out = EMPTY_PROBE_TRAJECTORY;
        let mut legs = EMPTY_ROUTE_LEGS;
        assert!(!sample_active_trajectory_into(
            &a,
            &mut scratch,
            &mut out,
            &mut legs
        ));
        let expected = build_pair(&a, &b, &mut ConflictProbeScratch::new());
        assert_eq!(
            probe_active_pair(&a, &b, &mut ConflictProbeScratch::new()),
            expected
        );
        assert_eq!(
            probe_active_pair(&b, &a, &mut ConflictProbeScratch::new()),
            build_pair(&b, &a, &mut ConflictProbeScratch::new())
        );
    }

    // Leg lengths computed once and supplied give the predictor's outputs bit for bit, from the
    // active point on; a slice of the wrong length is ignored; a refused input gives none.
    // REQ: OA-REG-073
    #[test]
    fn supplied_leg_lengths_give_the_same_samples_as_computing_them() {
        let mut route: Vec<RoutePoint> = (1..=30usize)
            .map(|index| {
                let mut vertex = point(40_000 * i32::try_from(index).unwrap());
                vertex.lat_e7 = i32::try_from((index * 7_919) % 90_000).unwrap() - 45_000;
                vertex.fix.ident.bytes[0] = b'A' + u8::try_from(index % 26).unwrap();
                vertex.fix.ident.bytes[1] = b'a' + u8::try_from(index / 26).unwrap();
                vertex
            })
            .collect();
        let mut end = point(200_000_000);
        end.fix.ident.bytes[0] = b'Z';
        route.push(end);
        let offsets: Vec<i64> = (0..=40).map(|step| step * 30_000).collect();
        for active in [0usize, 3, 17] {
            let mut input = issue(1, 1, *b"PLAN-A\0\0\0\0\0\0", 0, 0, 10_000, 0, &route);
            input.route_cursor.as_mut().unwrap().next_fix = route[active].fix;
            let mut legs = [0.0f64; MAX_ROUTE_POINTS];
            let count = route_leg_lengths(&input, &mut legs).unwrap();
            assert_eq!(count, route.len() - active);
            let blank = issue_trajectory_samples(&input, &offsets, &mut [EMPTY_SAMPLE; 41]);
            let (mut plain, mut cached) = ([EMPTY_SAMPLE; 41], [EMPTY_SAMPLE; 41]);
            let first = issue_trajectory_samples(&input, &offsets, &mut plain);
            let second =
                issue_trajectory_samples_with_legs(&input, &legs[..count], &offsets, &mut cached);
            assert_eq!(first.eta.refusal, second.eta.refusal);
            assert_eq!(blank.eta.refusal, Refusal::None);
            assert_eq!(plain, cached, "active {active}");
            // A slice of the wrong length is ignored.
            let mut ignored = [EMPTY_SAMPLE; 41];
            let wrong = [1.0f64; 3];
            issue_trajectory_samples_with_legs(&input, &wrong, &offsets, &mut ignored);
            assert_eq!(plain, ignored, "active {active}");
        }
        // An input the predictor refuses has no lengths, and a short buffer gives none either.
        let mut refused = issue(1, 1, *b"PLAN-A\0\0\0\0\0\0", 0, 0, 10_000, 0, &route);
        refused.route_cursor = None;
        assert_eq!(
            route_leg_lengths(&refused, &mut [0.0; MAX_ROUTE_POINTS]),
            None
        );
        let input = issue(1, 1, *b"PLAN-A\0\0\0\0\0\0", 0, 0, 10_000, 0, &route);
        assert_eq!(route_leg_lengths(&input, &mut [0.0; 3]), None);
    }

    const EMPTY_SAMPLE: HorizonOutput = HorizonOutput {
        horizon_ms: 0,
        predicted_time_ms: 0,
        lat_e7: 0,
        lon_e7: 0,
        altitude_ft: NO_ALTITUDE_FT,
        groundspeed_mmps: 0,
        flags: 0,
        available: Availability::Unavailable,
        refusal: Refusal::None,
        reserved: [0; 2],
    };

    // The leg lengths a flight hands the predictor are the first `count` it computed, none when
    // none were, and none when the count is more than the table holds.
    // REQ: OA-REG-073
    #[test]
    fn the_leg_slice_is_the_computed_lengths_and_no_more() {
        let mut legs = EMPTY_ROUTE_LEGS;
        assert!(legs.as_slice().is_empty());
        for (slot, value) in legs.lengths.iter_mut().zip(1..) {
            *slot = f64::from(value);
        }
        legs.count = 3;
        assert_eq!(legs.as_slice(), &[1.0, 2.0, 3.0]);
        legs.count = t::MAX_ROUTE_POINTS;
        assert_eq!(legs.as_slice().len(), t::MAX_ROUTE_POINTS);
        legs.count = t::MAX_ROUTE_POINTS + 1;
        assert!(legs.as_slice().is_empty());
    }
}
