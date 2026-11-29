# Rust assurance record

This record separates requirement validity, bounded proof, runtime testing, allocation checks, replay conservation, and physical-truth validation. Each answers a different question. Results are scoped to the stated source, harness, bounds, inputs and tools; a passing proof of a mistaken requirement is not evidence of intended behavior.

## Risk and evidence matrix

| Priority | Property / boundary | Suitable evidence | Current result and limit |
|---|---|---|---|
| **P0** | Output table columns stay aligned and preserve row bits; tracker decisions produce one accounted row for eligible confirmed updates/resyncs and none for ineligible events. Boundary: output helpers, decision dispatch, emit and replay. | Requirement traces; ordinary tests for production caller wiring; Kani for bounded table and dispatch properties; replay ledger keyed by event ordinal for end-to-end conservation. | The final Kani suite passes output append/full/clear and seven dispatch/accounting properties. Decision proofs have harness bounds/stubs; they do not prove all lookup/routing, arbitrary history or end-to-end data conservation. Output-column negative control was detected. A focused resync-emission negative control was detected after its paired positive proof passed. |
| **P0** | Numerical refusal restores pre-transaction history/filter/metadata/output and all but its refusal count; late replay does not commit a partial row/state. Boundary: `TrackTxn`/`OutputTxn`, in-order update and late replay. | Transactional runtime tests; Kani on production transaction boundaries with arbitrary retained pre-state, independently dirtied intermediate fields and field-by-field restoration comparison. Include output columns and counters; for late replay, append before the later failure. | Five in-order caller projections and fourteen late projections/reachability checks have bounded local PASS records. The late conjunction covers its shared two-event fixture. Broader arbitrary-state rollback remains incomplete; resource-limited combined attempts establish no proof result. |
| **P1** | Ring/anchor invariant and chronological replay across wrap, eviction, late insertion and resync. Boundary: ring helpers, reconstruction and update order. | Kani for production ring bounds and short sequences; differential/property tests against an independently structured chronological reference. | Finite traces cover tested sequences only. If the reference shares filter equations, it cannot independently validate filter math. Report evicted/refused history explicitly. |
| **P1** | Full address and anonymous/local namespaces do not alias; invalid/exhausted keys are refused. Boundary: tracker lookup, `FixedMap`, fusion dispatch, reserved radar namespace and output flags. | Kani for key/range/no-wrap boundary logic; multi-radar integration tests with equal or near kinematics, missing/conflicting codes and ambiguity. | Small map proofs cover their declared slots/operations and stubs only. They do not establish fusion identity end to end. Proximity supports association, not identity. |
| **P1** | Runtime capacity is fixed and excess work/data is visible; prohibited hot routes do not allocate. Boundary: tracker/fusion buffers, output, scratch and allocator hooks. | Counting allocator with positive and injected-allocation controls on declared routes; maximum-capacity integration tests; source review and memory accounting. | Allocator evidence is route-scoped and cannot prove all inputs/cores or observe every OS allocation mechanism. Kani is for small capacity arithmetic, not a full symbolic tracker. |
| **P1** | Input-dependent work is charged before it is performed; budget refusal preserves state and accounts for omitted input. Boundary: candidate, grid/sort, exact-test and retirement loops. | Map every input-sized loop to its pre-charge; exhaustion tests at every work class and across sources; arithmetic proof for budget helper; worst-case latency measurement. | Tests cannot guarantee future loops are charged; counters do not prove WCET. Keep a source-reviewable loop-to-charge map and a separate worst-case deadline result. |
| **P1** | Timestamp split arithmetic and refusal cases are exact and overflow-safe. Boundary: production `mono_split` helper used by replay clock classification. | Kani for bounded symbolic properties; Creusot contracts for the pure helper; stable-toolchain tests for caller wiring. | Kani full-typed monotonic split passes in the accepted suite. Creusot v0.14.0 proves the direct production helper contract (11 goals); see the Creusot record below. Neither proves full clock policy, stream order, scheduling or generated-code equivalence. |
| **P2** | Memory safety / undefined behavior on executed paths. Boundary: unsafe code, FFI, pointer/slice and allocator edges. | Review unsafe contracts; Miri for supported Rust abstract-machine checks on selected executions; sanitizers for exercised error classes on supported targets. | Three exact timestamp/rollback/recovery regressions passed under pinned Miri; no sanitizer result is claimed. These tools do not exhaust inputs or prove tracker semantics, allocation freedom, deadlines or accuracy. |
| **P2** | Estimator behavior, uncertainty and physical accuracy. Boundary: filter/turn math, covariance, truth/reference and scoring. | Independent analytic/high-precision cases; synthetic truth with known noise; predeclared held-out/prospective metrics with full denominators and exclusions. | Formal tools can establish selected arithmetic/state properties, not agreement with aircraft dynamics or physical truth. Correlated split-ADS-B agreement is not independent physical validation; RMS/NIS alone does not establish calibration. |
| **P2** | End-to-end conservation and operational performance. Boundary: ingestion, ordering, fusion, tracker, serialization and deployment. | Frozen input/source/binary manifests; independent conservation checker; complete replay dispositions/output comparisons; worst-case load and latency measurement. | A replay applies only to its data, build, reference method and configuration. It does not establish untouched holdout, live integration, all-NAS capacity or independent truth unless those were tested. |

## Current verification results

Kani 0.68.0 has 112 registered proofs, including 103 enabled proofs and nine disabled experiments.
- The earlier complete CI run at `a006cea` passed 81 proofs. Fourteen parser and decoder proofs were registered on 2026-11-20 after local passes.
- Each entry records a time in `ci_seconds` and identifies its source as CI or local. The enabled registry contains 32 nightly proofs over 120 s and 71 push proofs.
- A push or pull request runs the push-tier proofs of the packages it changes, and of every package that depends on them, in four balanced shards. A change to the registry, the runner, the workflow, the toolchain, the lock file or a few listed paths runs the whole push tier. The full registry runs nightly and on manual dispatch.
- The 19 large-move and snapshot proofs of RT-239 (listed in [Verification](VERIFICATION.md)) were each run locally on 2026-11-20 and are recorded in the status file under `rt239_large_move_snapshot_runs`: eighteen at `5e2d601`, and `large-move-decision-rejected` at `007a8a4`, which changed only that harness.
- The [historical source: machine-readable record](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L1206) keeps the earlier local results in distinct frozen source groups, without the records of retired proofs. It is a cumulative local record, not one fresh-checkout run.
- After the core/shell split moved `mono_split.rs` to `crates/oa-replay/src/core/`, the registered harness id is `core::mono_split::proofs::split_matches_i128_for_the_full_typed_domain`; that one proof was rerun locally (PASS, nine covers satisfied) and is recorded as a new source group in the status file, with the earlier record kept. The 43 records are unchanged by that move.

The OA-SAF-016 harness checks the first representable timestamp beyond the horizon for a fresh net
across valid signed clocks and configuration values. It checks counted refusal, unavailability and
recovery on a valid report, and separately checks the saturated horizon. At `781c779` Kani passed
all assertions and five required covers in 8.74 s including build and verification. The result JSON
SHA-256 is `67e48de4ff1f787e12f1c2f725893ecf16f7c627d846766888b00966a205b389`.

The OA-RPL-188 clock harness checks one observation across its admitted clock states, including
consecutive candidates, the backward vote and its tie rule. Kani passed all assertions and the
three forward, backward and outvoted covers in 42.43 s including build and verification. The
`clock.rs` source and result JSON SHA-256 digests are
`d62a100c8b27ba5b0a4f3ceb64cde244bbb9778358b37992c7c4fb6a79e7194d` and
`c66accd5d3ed985d188a2d703ee07249ebb9f0ee54806541c1e8003353cfa276`.

Five added in-order caller proofs independently vary and dirty the selected current-filter, anchor-filter, ring, metadata or statistics projection before modeled refusal. Production capture and restore calls remain in the path. These establish each selected projection through the actual caller; their differing other prestate fields do not establish an arbitrary simultaneous-state theorem.

Late replay uses six postcondition proofs for each output capacity: current filter, anchor filter, all ring entries and indexing metadata, other track metadata, statistics with one saturating numerical-refusal increment, and output. Each capacity's six proofs share the same two-event fixture, symbolic inputs, stubs and actual production call. Their conjunction establishes the complete declared rollback postcondition for that fixture. Two separate reachability proofs confirm an output attempt before later numerical refusal, for append capacity 2 and overflow capacity 1. Before/after track observations read raw columns independently of production transaction capture. The filter seam models first success and later refusal; this does not prove nonlinear filtering, arbitrary prestates or other histories.

The late family uses reviewed scoped loop bounds (3, 2, 2, 3) within the unchanged global unwind of 16. Every unwinding assertion remains required. The runner checks exact closed preset arguments, fixture/source locations and actual loop diagnostics, including the base scan's observed completion before its bound. CBMC loop ids embed the crate disambiguator, which cargo recomputes whenever any dependency changes, so the registry stores them as templates. Before each run the runner compiles the harness (`--only-codegen`), lists the loops of the goto program with `goto-instrument --show-loops`, and requires the loops of `update_late` to be exactly the registered set (one disambiguator, indexes 0-3, registered file, function and source line); any moved, missing or extra loop fails the run. Only the discovered exact ids reach `--unwindset`, the discovery (ids, locations, goto binary and listing hashes) is recorded in the evidence, and the log check then confirms the bound at those ids and locations. A stale selector, incomplete report or resource failure cannot pass acceptance.

The runner invokes and records Cargo 1.89.0. Generated loop identities differ between builds because they embed the crate disambiguator; the runner therefore discovers the ids (above) and requires the log diagnostics to use exactly those ids, so unknown or mixed identities fail. CI at `4785bf3` rejected fourteen loop bindings while all 43 raw reports passed. That CI result remains failed. Two real local checks and an intended rollback counterexample validate the corrected runner; the complete exact-revision CI run remains a separate requirement. CI stops after its first non-passing proof, records the remaining obligations as `NOT_RUN`, and retains the failure diagnostics.

Two full-64 sensor proofs cover the canonical full-table fixture with IDs 0..63: existing-ID maximum-time update, and fresh ID 64 evicting the first oldest entry. Stored/report timestamps span all i64 values and the eviction counter spans u64. The first-argmin witness exists for every nonempty finite timestamp array; the strict-earlier condition selects its unique first minimum. This pair covers the original finite fixture contract, not arbitrary table layouts or every u16 ID assignment.

The combined experiments remain disabled. The broader arbitrary-state in-order proof is incomplete; the combined sensor/late fixture properties have the separate evidence above. The combined overflow attempt exhausted Kani-driver memory without producing a result JSON; the current assertion-only combined append configuration was not run. Earlier failed/time-limited runs remain recorded as such. No resource failure is a counterexample or a proof.

**Negative controls:** omitted output column, missing resync output attempt and incorrect timestamp split were detected in the earlier checks; the timestamp control was also detected by Creusot. Added controls detect an omitted actual caller restore, incorrect oldest-sensor tie-breaking and omitted late output restoration at their intended assertions. The larger historical inconclusive controls remain distinct from these detections.

**Creusot v0.14.0:** the assurance package imports the same `mono_split.rs` production helper used by replay; it does not prove a separately copied model. The helper has no preconditions and specifies the exact `Some`/`None` eligibility and representability split and returned values. Eleven proof goals passed: ten with Alt-Ergo and the helper contract with Z3. No custom trusted external specification was added. A wrong-step mutant translated and its `vc_split` obligation failed as expected. This proves the helper contract under the pinned Creusot/Why3/solver model, not the replay clock as a whole or stable Rust machine code.

**Miri:** three exact production regression executions passed under `nightly-2026-08-21` with default interpreter checks: timestamp refusals/signed boundaries, partial late-replay rollback, and invalid-anchor recovery. The CI workflow requires each selected test to execute exactly once. This covers those executions only.

**Runtime checks:** the prior complete product run recorded 1,890 passing Rust tests. This phase's affected-package checks passed 446 Rust tests under 1.89.0, with formatting, Clippy and requirements traceability passing. These are regression results, not operational performance results.

The allocation gate requires zero allocation or reallocation calls in every selected measurement window and detects an injected allocation in every window. Its source route ledger requires positive observable evidence for tracker/fusion, CA cycle and shared-predictor probe, active SUA probe, runway final monitor and ARV, alongside existing NAM/display/safety/route fixtures. Fixtures include the default 4,096-track capacity and both full 1,048,576-entry pending queues; duplicates, extra hard reports and deliberate capacity losses are explicitly counted. These synthetic allocation-detector executions do not establish diverse-traffic throughput, global C5/C7 or worst-case deadlines. See [validation scope](VALIDATION.md) and [fixture details](../validation/oa-alloc-check/README.md).

## Reproduce the checks

Install the pinned tools shown in [.github/workflows/rust-proofs.yml](../.github/workflows/rust-proofs.yml), including product Rust 1.89.0 and Kani 0.68.0. Run the registry sequentially from the repository root, with a new evidence directory:

```sh
python3 tools/test_kani_validation.py
python3 tools/test_rust_proof_suite.py
# Historical provisioning procedure: https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/packages/runs/proof-controls/manifest.json#L85
python3 tools/rust_proof_suite.py --repo "$PWD" \
  --registry "$PWD/tools/rust_proofs.json" \
  --out /tmp/oa-rust-proof-evidence --target-dir /tmp/oa-rust-proof-cache --fail-fast
```

The runner records source and tool identities, exact commands, required branch covers, declared stubs, raw results, and resource outcomes. It refuses partial reports, mismatched bindings, failed assertions/unwind checks, and missing required covers. A compiler-cloned cover site must have a satisfied instance; an unsatisfiable site alone cannot pass. Build caches are namespaced by the resolved checkout path, and solver runs are offline and single-job.

The [historical source: Creusot package instructions](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L1181) describe its separate pinned toolchain and direct production-source import. It adds no product dependency. [historical source: `tools/prepare_rust_proof_controls.py`](https://github.com/AvilaLabs/OpenATCA-evidence/blob/4e95a3642771666f6bd4278108445830dbdbbffd/source/64c44e7/manifest.json#L941) freezes source and prepares isolated one-site negative-control checkouts; provisioning alone is not a proof or a detected control.

## Requirements and claims

Requirements specify the intended property; tests exercise chosen production executions; bounded proof harnesses quantify over inputs admitted by their assumptions and unwind limits. Keep requirements linked to tests/proofs, and review the oracle independently. If a proof stubs a decision, its conclusion is conditional on that decision. Tests remain necessary for caller wiring and realistic replay. For state restoration, compare against an independent pre-state that uses non-default/arbitrary field values; do not let the expected state share mutations with the transaction under test.

## Tool boundaries

- **Kani**: bounded symbolic checking with explicit assumptions, stubs, loop limits and configured capacities. A passing bounded harness is not induction over arbitrary histories or proof of code it does not reach.
- **Creusot**: deductive contracts for the directly imported production helper. Record toolchain, solver, trusted model and source identity; a helper proof does not verify its caller or system.
- **Miri/sanitizers**: complementary checks on executed paths and supported operations, not exhaustive model checking.
- **Allocator/performance runs**: observations on named routes and hardware/configurations; controls validate the measurement, not unexecuted routes. Refused, dropped or overflowed work must remain visible.
- **Replay and independent truth**: evidence about conservation and empirical behavior. Verifiers cannot establish truth-source independence or model validity.

## Release state

The assurance/release gate remains **OPEN**. Global allocation/work-budget coverage, matched ERAM comparison, and independent holdout/physical truth remain unresolved. The accepted Kani subset, Creusot helper proof, and runtime tests do not close those project-level claims or establish that the entire project is verified.
