# Verification

This page explains how OpenATCA's code is verified and what each method establishes. It is not a
certification claim. For the assurance basis, see [RULESET.md](RULESET.md), section V. For current
gaps, see [STATUS.md](STATUS.md).

Evidence answers one question at a time. A passing proof of a wrong requirement shows nothing
about intended behaviour. A test shows only the executions it runs. Each result below holds only
for its stated source, bounds, inputs and tools.

## Methods

| Method | Establishes | Does not establish |
|---|---|---|
| Requirements-based tests | The tested executions meet the requirement, including caller wiring | Behaviour on inputs not run |
| Data runs | A requirement about real FAA or USGS data holds on that data, when run against it | Anything in CI: CI has no real data. A data run counts only once its result is recorded |
| Property sweeps | A property over a seeded sample of the whole input domain, with edge cases kept as separate tests | Exhaustive coverage |
| Kani bounded proofs | A property for every input within the harness's bounds, assumptions and stubs | Anything beyond the bound, or code a stub replaces |
| Creusot | The contract of `mono_split`, the replay clock helper, under the pinned solver model | The caller, the clock policy or generated machine code |
| Miri | No undefined behaviour on three named executions | Other executions |
| Mutation testing | Changed safety-related code is constrained by tests | Unchanged code, and crates outside the mutation list. Survivors in the session crate and the replay tool do not stop a landing |
| Fuzzing | No crash or hang on byte-level decoders over the fuzzed inputs | Semantic correctness |
| Counting allocator | No allocation after initialization on the named routes | Routes not run |
| Cross-architecture replay | Bit-identical tracker output on x86-64 and aarch64 | Other platforms |
| Traceability (`oa-trace`) | Every requirement links to a test, proof or data run, and every hazard to its mitigations. Data runs and tests that never run are listed apart | That the linked test is sufficient |

**Floating-point checks.** Floating-point geometry and the safety predicates built on it (conflict
alert, MSAW, runway occupancy) are not proved with Kani as a rule, because bounded proofs over
symbolic doubles rarely finish. They are checked by:
- sweeps of 20,000 to 40,000 cases;
- dense tests against exact or high-precision oracles;
- for conflict alert, a composition of proofs with tested links (below).

**Integer and byte logic.** Kani is used where the input is naturally bounded:
- parsers and decoders of untrusted input;
- clock and gate logic;
- fixed-capacity tables;
- transaction rollback;
- freedom from panics.

## Bounded proofs

Harnesses are compiled only under `#[cfg(kani)]` and never ship. Each one is tagged `// REQ:`
above `#[kani::proof]`.

**The registry.** [`tools/rust_proofs.json`](../tools/rust_proofs.json) is the authoritative
inventory. For each harness it records:
- its package and exact name;
- its tier;
- its stubs;
- its required covers;
- its CI time, or `none` until the first CI run measures it;
- for a disabled entry, the reason it is disabled.

Unwind and solver settings are attributes on the harness in the source.

The runner [`tools/rust_proof_suite.py`](../tools/rust_proof_suite.py) records the source and tool
identities of each result. It refuses partial reports, failed assertions, failed unwinding checks
and missing required covers.

**Gates.**
- **Registry matches source.** The harnesses in the source must equal the registry. A harness
  that is not registered fails CI, so no proof is counted without being run.
- **No vacuous proof.** Every enabled harness ends with a required cover. A harness whose
  assumptions exclude every input never reaches it, and fails as vacuous. A single unreachable
  assertion, such as one in a dead branch, is still allowed.

**What runs when** ([rust-proofs.yml](../.github/workflows/rust-proofs.yml)):
- A push to `main` runs the push-tier proofs of the changed packages and of every package
  that depends on them (after landing; a lane changing proofs can dispatch the workflow on its ref first).
- The full registry, nightly tier included, runs on the schedule (05:17 UTC daily) and on
  manual dispatch. The nightly tier holds the heavy tracker-state proofs (large-move, late-replay,
  snapshot, and any other oa-track-core proof over 60 s) and anything
  recorded over 120 s. They are still proved, once a day, not on every push.

**Bounds and assumptions.** Every harness states its bound, its assumptions about state, and its
stubs. A bound is part of the result: a proof says nothing about a longer input. A stub replaces a
function with a contract, and it is sound only where that function is proved or tested against the
contract separately.

**Retired proofs.** Proofs that repeated a test or split one concrete scenario are removed, and a
test checks each property:
- **Refused report during a large move (OA-TRK-354).** `large-move-decision-rejected` stays. The
  pool snapshot and the track's other columns are checked by the seeded test
  `a_report_that_is_not_applied_leaves_the_whole_pool_snapshot_and_the_track_unchanged`
  (`oa-track-core`), and from outside the crate by
  `refused_reports_leave_the_moves_snapshot_unchanged_over_seeded_cases` (`oa-track`).
- **Late-replay rollback (OA-TRK-335).** The two
  `numerical_failure_after_partial_late_replay_*` tests in `oa-track-core` check the rollback with
  room in the output table and with the table full.

These tests run concrete cases. They do not cover every state, and no requirement says they do.

**Results.** Results are the CI and local runs recorded by the runner, stored with the evidence.
This page does not copy them, because copies go stale.

**Disabled entries.** Nine registry entries are disabled, among them the late replay rollback
proof (`tracker-late-replay-rollback`) and the CAT021 and CAT062 walks. Each records its reason in the registry, and the registry
gate refuses a disabled entry without one.

## What the bounded proofs could not reach

The following did not finish within the memory and time limits. They remain tested and fuzzed,
not proved:
- whole-block ASTERIX decoding and its round trip;
- the 23-bit and wider position conversions;
- `FixedMap` beyond two slots and four operations;
- an ADS-B payload of more than four records.

What is proved instead covers the parts these rely on:
- ASTERIX framing;
- the FSPEC parse;
- the walk of every data item;
- the field primitives.

## Conflict alert prediction

`oa_ca::solve::predict` returns either nothing or a prediction whose time to loss is finite and
inside the look-ahead, and whose two misses are finite and not negative (OA-CA-029). The property
is a composition:
- **Proved:**
  - the bounds on the horizontal and vertical spans and their meet;
  - the time of closest approach;
  - the square root of the discriminant;
  - the closest point and the horizontal miss, on the real function.
- **Tested over their whole domain:**
  - the first step's decision for a pair already inside the limit;
  - `prediction_of`.

  Each is a short branching function, checked by edge tests and 40,000 random cases.

The miss depends on the exact rounding of `oa_ieee::sqrt` and on no other library contract. The
grid's pair test (OA-CA-033, OA-CA-034) is covered by dense deterministic tests and is not
proved.

## Tracker transactions

Kani proofs cover the tracker's output table, decision dispatch and numerical-refusal rollback.
They run on bounded fixtures: an in-order caller projection. They do not prove rollback from
arbitrary state or arbitrary histories, and the late replay is tested, not proved. Transactional
runtime tests cover those cases. A restoration proof compares against an
independent pre-state with non-default values, so the expected state never shares a mutation with
the transaction under test.

## What verification does not cover

- **Accuracy.** Proofs are about logic. Position, speed and alert accuracy against truth are
  measured by replay and scoring, and those results apply only to their data and build.
- **The toolchain.** Kani's models of the standard library are trusted, and Kani builds with a
  different compiler than the shipped binary.
- **Concurrency, I/O and timing.** These are not in any harness.
- **Deadlines.** The worst-case execution time is measured, not proved.

## Running the checks

Install the tools pinned in [rust-proofs.yml](../.github/workflows/rust-proofs.yml): Rust 1.89.0
and Kani 0.68.0. Then run:

```sh
python3 tools/test_kani_validation.py
python3 tools/test_rust_proof_suite.py
python3 tools/rust_proof_suite.py --repo "$PWD" --registry "$PWD/tools/rust_proofs.json" \
  --out /tmp/oa-proof-evidence --target-dir /tmp/oa-proof-cache --fail-fast
```

A data run: `OPENATCA_DATA=<data root> cargo test -p <package> -- --ignored`. Each data-run test
fails if its data is absent.

A single harness: `cargo kani -p <package> --harness <name>`. Several harnesses need more than
4 GB of memory. Run them one at a time.

## Certification context

RTCA DO-333 supplements DO-278A on the use of formal methods. This page describes what was
checked. Using it as certification evidence would require all of the following:
- the soundness of each tool argued;
- the requirements confirmed as those the system is assessed against;
- the proofs repeated from a controlled environment.
