# Roadmap

This page lists the milestones and the exit criteria that close each one. What is built today is
in [STATUS.md](STATUS.md). The milestones carry no dates.

A milestone closes when every exit criterion is met, or when a missed criterion has a written
diagnosis and an accepted next step. Each result is reproducible from:
- the recording;
- the scoring-code version;
- the replay state hash.

Comparative criteria use three bars ([BENCHMARKS.md](BENCHMARKS.md)):
- the published floor, which is the Recommended value of the governing standard;
- the legacy system, measured by OpenATCA on the same recorded traffic;
- the best published research result.

**Regions:**
- **Recorded milestones:** Chicago Center (ZAU) and its TRACONs, C90 first.
- **Live shadow:** Jacksonville Center (ZJX) and Orlando TRACON (F11), within range of the
  project's own ADS-B receiver.
- **Whole-NAS milestone:** extends to every centre and TRACON.

## M0. Airspace foundation

NASR and CIFP parsers, the airspace model, the requirements register and traceability tooling.

## M1. Record and replay

SWIM adapters and decoders, a recorder with per-feed health, and streaming deterministic replay.

Exit:
- one command replays a recorded day with all sources merged;
- two runs give the same hash;
- feed health shows no unexplained gap.

## M2. Benchmark harness and legacy baseline

This milestone measures the legacy system before OpenATCA builds the function that must beat it.
The same scoring code later scores OpenATCA.

Builds:
- reference trajectories smoothed from ADS-B;
- event extraction;
- scoring code;
- legacy baselines from SWIM: ERAM track accuracy, TBFM and TFMS time estimates, and ERAM route
  conversion.

Exit: every benchmark row has a measured legacy value where SWIM carries the legacy output, and a
sourced floor where a standard covers it.

## M3. Surveillance tracking

Builds:
- a multi-sensor tracker that weights ADS-B by its reported integrity;
- ASTERIX categories 021, 048 and 062;
- radar simulated from ADS-B truth;
- ADS-B integrity checks;
- flight-plan-to-track correlation, with every uncorrelated track shown.

Exit:
- **Track quality:** every ESASSP tracking indicator meets its Recommended value. Position error,
  velocity error, probability of update and gaps all beat the measured ERAM values.
- **Track errors:** no falsely confirmed tracks over a recorded day. Track swaps and initiation
  delay are reported.
- **Spoofing:** detection of injected spoofs is at least 95%, with at most 1e-3 false positives.
- **Capacity:** the peak traffic of all 20 centres runs in real time on one ordinary machine, with
  latency measured.

## M4. Flight data processing and trajectory

Builds:
- **Flight plans:**
  - the plan lifecycle from FIXM and ICAO formats;
  - duplicate-plan detection;
  - route conversion against NASR and CIFP.
- **Trajectory:** one 4D trajectory per flight, shared by every function and carrying its
  uncertainty.
- **Ownership:** track and sector ownership, with handoffs as a state machine whose properties
  are tested, and proved where the state space allows.
- **Monitoring and probing:**
  - conformance monitoring;
  - a medium-term conflict probe;
  - meter-fix time estimates.

Exit:
- Trajectory error at 5, 10 and 20 minutes beats the measured legacy estimates.
- Meter-fix time error has a smaller spread than TBFM's.
- Route conversion agrees with ERAM's, or each disagreement is explained.
- Every input message type has a stated work bound, and the known legacy failure inputs pass as
  replays ([LEGACY_SHORTCOMINGS.md](LEGACY_SHORTCOMINGS.md)).

## M5. Safety nets

Builds:
- conflict alert;
- minimum safe altitude warning;
- approach path monitoring;
- area proximity warning.

They run on 3DEP terrain, the FAA obstacle file and MVA and MIA charts. Terrain maxima are
conservative: every cell touching a protection volume counts, and the height between samples is
bounded, not interpolated away.

Exit:
- **Encounter models:** a Monte Carlo evaluation over the MIT Lincoln Laboratory encounter models
  reports risk ratio, missed alerts and nuisance alerts against legacy-style logic. Nuisance
  alerts fall with no rise in missed alerts.
- **Warning time:** at least the EUROCONTROL specification value, and at least the published
  ERAM and STARS parameters.
- **Recorded traffic:** every recorded loss of separation and low-altitude event is alerted.
  Nuisance alerts are counted and classified.
- **Proof:** the integer and state logic of each safety net has bounded Kani proofs; the
  floating-point geometry is tested against a reference (docs/VERIFICATION.md).

## M6. Resilience and overload

Builds:
- active-active replicas of the deterministic state machine;
- staged updates with automatic rollback;
- load shedding in a written order;
- feed-degradation detection;
- legacy interface emulators that misbehave on purpose.

Exit:
- Every scenario in [resilience/README.md](resilience/README.md), including each incident in
  [LEGACY_SHORTCOMINGS.md](LEGACY_SHORTCOMINGS.md), passes.
- Failover loses no state and leaves no surveillance gap under fault injection.
- Availability is argued from measured failover results.

## M7. Live shadow

Live operation in ZJX and F11 on SWIM and the project's own receiver, with a daily difference
report against ERAM by function.

Exit: 30 consecutive days with no unexplained difference and no unhandled feed event.

## M8. Controller display

En route and terminal positions on the KMS backend, including:
- data blocks placed without overlap;
- alerts on the data block;
- settings that persist per position;
- degraded modes that use the same display and commands.

Exit: an evaluation on recorded traffic by people who have worked ERAM or STARS positions, with
their findings recorded and acted on.

## M9. Whole NAS on one machine

Builds:
- adaptation for every centre and TRACON, generated from NASR and CIFP each AIRAC cycle, with a
  diff of what changed;
- whole-NAS replay and shadow in real time on one ordinary machine. The reference is an Intel
  Core i3-N305 with 30 GB of memory.

The claim compares compute and hardware cost. Operations still need redundant, separated machines
and an assurance case.

Exit:
- Every facility adapts with no hand edit, or each hand edit is recorded with its reason.
- Whole-NAS peak load runs in real time on at most half the reference machine's cores.
- Accuracy and alert results equal the per-region runs.
- Compute, memory and program size are published with the recording and the state hash.

## Order

M1, M2, M3, M4, M5, M6, M7, then M9. M8 runs alongside from M3 onward. M3 and M4 can overlap once
M2's scoring code exists.
