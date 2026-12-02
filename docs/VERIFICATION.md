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
| Mutation testing | Changed safety-related code is constrained by tests | Unchanged code, and crates outside the mutation list |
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
- A push or pull request runs the push-tier proofs of the changed packages and of every package
  that depends on them.
- The full registry, nightly tier included, runs on the schedule (05:17 UTC daily) and on
  manual dispatch. The nightly tier holds the heavy tracker-state proofs (large-move, late-replay,
  snapshot, and any other oa-track-core proof over 60 s) and anything
  recorded over 120 s. They are still proved, once a day, not on every push.

**Bounds and assumptions.** Every harness states its bound, its assumptions about state, and its
stubs. A bound is part of the result: a proof says nothing about a longer input. A stub replaces a
function with a contract, and it is sound only where that function is proved or tested against the
contract separately.

**Splitting a proof to fit the runner.** (Retired: the 24 `large-move-decision-rejected-snapshot-*`
proofs and the nine `large-move-decision-rejected-{category,state-and-counts,first-times,
last-time-and-updates,other-counters,current-filter,current-filter-horizontal,ring,anchor-filter}`
splits; `large-move-decision-rejected` stays, and the seeded sweep
`refused_reports_leave_the_moves_snapshot_unchanged_over_seeded_cases` checks the snapshot.) A CI runner has 16 GiB. The large-move rejected proofs
(OA-TRK-354) peaked near it, because each ended by comparing the whole pool snapshot bit for bit
(two filters, the 12-entry ring and the scalar columns), and a bit-for-bit comparison of one
structure costs several GiB however few of its inputs are symbolic. Two changes brought every one
under 6 GiB with the same claim:
- The bit-equality helpers assert one accumulated boolean per structure instead of one assertion
  per field. Every field is still compared bit for bit.
- The whole-snapshot assertion moved into three harnesses per symbolic group: the current filter
  (`cur`), the anchor filter (`anchor`) and the ring with the scalar columns (`ring`). The
  conjunction of the three is the old assertion (`assert_snap_bits`).

The scenario has eight groups, one of them symbolic in each harness (`Part` in `proofs.rs`): the
move and counters, the last-update time and update count, the first and confirmation times, the
state and counts, the category, the current filter, the anchor filter, and the first ring entry.
The old proofs took exactly these eight, and so do the new ones; no group was added, dropped or
narrowed. Each new harness runs the same scenario with the same stubs, and ends in the one
comparison of its structure.

| Old proof (group) | Old snapshot assertion | New harnesses, whose conjunction implies it |
|---|---|---|
| `large-move-decision-rejected` (moves) | snapshot unchanged: current filter, anchor filter, ring, scalars | `large-move-decision-rejected-snapshot-{cur,anchor,ring}-moves` |
| `-last-time-and-updates` | same | `-snapshot-{cur,anchor,ring}-last-time-and-updates` |
| `-first-times` | same | `-snapshot-{cur,anchor,ring}-first-times` |
| `-state-and-counts` | same | `-snapshot-{cur,anchor,ring}-state-and-counts` |
| `-category` | same | `-snapshot-{cur,anchor,ring}-category` |
| `-current-filter-snapshot` (current filter) | same, whole snapshot | `-snapshot-{cur,anchor,ring}-current-filter` |
| `-anchor-filter-snapshot` (anchor filter) | same, whole snapshot | `-snapshot-{cur,anchor,ring}-anchor-filter` |
| `-ring` (first ring entry) | ring as before, then the same snapshot assertion | `-snapshot-{cur,anchor,ring}-ring-entry`; the ring claim stays in `-ring` |

Each old proof keeps its own non-snapshot claim in its own harness (the counters, times, filter or
ring after the update); only the snapshot assertion moved. `large-move-decision-rejected-other-counters`,
`-current-filter`, `-current-filter-horizontal` and `-anchor-filter` never asserted the snapshot
and are unchanged in claim. The `cur` harness compares `TrackSnap.cur`; `anchor` compares
`TrackSnap.anchor`; `ring` compares `TrackSnap.ring` and every scalar field (`first_ns`,
`confirmed_ns`, `last_ns`, `cat`, `updates`, `state`, `hits`, `ring_len`, `ring_head`).

Checked by `test_the_snapshot_harnesses_cover_every_group_and_every_snapshot_field_exactly_once`
in `tools/test_rust_proof_suite.py`, on every CI run: the `Part` selector has exactly the eight
groups above; each (group, structure) pair has exactly one harness that runs that group and calls
that structure's check; all 24 are in the registry; and the three checks together cover every
field of `TrackSnap` once.

**Late-replay projections.** (Retired: all 22 `late-{append,overflow}-*` proofs; the unit tests
`numerical_failure_after_partial_late_replay_*` check the rollback.) The OA-TRK-335 late-replay rollback is proved as a conjunction of
projections of one concrete scenario (`run_late_replay_case`), for an append and an overflow case.
The scenario alone peaks near 3.5 GiB, so a projection that compares a whole filter or the output
row did not fit 6 GiB. The two filter projections and the output projection are each split in two,
and the conjunction is unchanged:

| Old proof | Old assertion | New harnesses |
|---|---|---|
| `late-{append,overflow}-current-filter-projection` | the current filter equals its value before the update, bit for bit | `-current-filter-horizontal-projection` (both models' state, covariance and weight), `-current-filter-rest-projection` (vertical filter, trigonometry, every scalar) |
| `late-{append,overflow}-anchor-filter-projection` | the anchor filter equals its value before the update, bit for bit | `-anchor-filter-horizontal-projection`, `-anchor-filter-rest-projection` |
| `late-{append,overflow}-output-projection` | the output's column lengths, overflow count and capacity are as before, one row is held, and it is the sentinel bit for bit | `-output-lens-projection` (lengths, overflow, capacity, one row held), `-output-row-projection` (one row held, equal to the sentinel) |

`late-append-anchor-filter-horizontal-projection` stays at 6,222 MiB (6.08 GiB), 78 MiB over
6 GiB, and is accepted as it is. Splitting it by model was tried and measured 6,157 MiB for each
half, a saving of about 1%: the cost is in the append scenario's anchor-filter setup, not in the
comparison, so the split only added proofs. The memory train's redesign of the transaction and
snapshot (an undo log in place of the snapshot pool) will rewrite these proofs.

The horizontal and rest halves of a filter are the two functions `filter_bits_same_horizontal`
and `filter_bits_same_rest`, whose conjunction is `filter_bits_same`; no field is in neither. The
ring, metadata, stats and reachability projections are unchanged, and the combined proofs
(`late-*-combined`, disabled) still call the whole `assert_late_*_projection` set. The test
`test_late_rollback_conjunction_has_every_component_and_reachability_case` checks that each mode
has exactly the nine projections and the reachability proof, with the same stubs and loop bounds.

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
They run on bounded fixtures: an in-order caller projection, and a late replay of two events at
each output capacity. They do not prove rollback from arbitrary state or arbitrary histories.
Transactional runtime tests cover those cases. A restoration proof compares against an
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
