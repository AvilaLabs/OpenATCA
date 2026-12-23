# Ruleset

This is the design and assurance law for OpenATCA. It serves two purposes:
- it is the data-oriented design standard for the code;
- it is the critical-systems standard against which every change is checked.

A change that breaks a MUST rule is not merged.

Rule IDs are stable and code cites them, so a retired rule keeps its ID, marked RETIRED.

**Severity:**
- **MUST:** inviolable.
- **DEFAULT:** the rule unless the exception is recorded at the site as a comment naming the rule
  and the reason.

**Enforcement** (each rule names one):
- **[M]** a mechanical check that fails CI;
- **[T]** a test that fails CI;
- **[R]** review against this document.

A rule enforced only by review is a candidate for a mechanical check.

## V. Assurance basis

- **V1 MUST.** The safety-related chain is developed to **RTCA DO-278A Assurance Level 2**.
  - The chain runs from surveillance input through tracking, flight-data correlation, conflict
    alert, MSAW and the alert display.
  - It includes the data that configures the chain: adaptation, terrain, obstacles, pressure
    settings and safety-net parameters.
  - Other product code is AL3.
  - Code that no product path reaches does not qualify for either level, and is removed (S6). [R]
- **V2 MUST.** Every product requirement is a testable statement in [REQUIREMENTS.md](../REQUIREMENTS.md),
  traced up to a hazard or a system function and down to at least one test or proof. [M] `oa-trace`
- **V3 MUST.** AL2 code meets requirements-based testing, decision coverage of the AL2 code, and
  robustness tests for every input class that is out of range, missing, stale or contradictory.
  [T] for robustness. Decision coverage is to be measured in CI, and until it is, this rule is
  [R] and is listed as a gap in [STATUS.md](STATUS.md).
- **V4 MUST.** Verification is independent of authorship: the author of a change does not
  approve it. Review findings and their dispositions are recorded. [R]
- **V5 MUST.** A tool whose output is taken as evidence (`oa-trace`, the proof runner, the CI
  gates, the mutation gate) is a DO-330 Criterion 3 tool. It has its own requirements and tests.
  A tool that can pass a defective input is a defect in the tool. [T]
- **V6 MUST.** Hazards, their analyses and their mitigations are kept in
  [the program safety plan](safety/PROGRAM_SAFETY_PLAN.md) and `docs/safety/hazard-log/`. Each
  mitigation names the requirement and test that carries it. [M] `oa-trace` hazard trace

## S. Safety behaviour

These rules come from the defects that matter most in an alerting system. Each one is enforced by
tests, not by review alone.

- **S1 MUST. An unknown is never made to look safe.**
  - A value that is missing, invalid, stale or not yet converged is carried as unknown, with a
    flag. Otherwise it is replaced by its conservative bound: the bound that makes an alert more
    likely, never less.
  - Forbidden examples:
    - NaN read as zero or level;
    - an unknown age read as fresh;
    - unknown quality read as good;
    - a smaller radius or sigma than the evidence supports;
    - a prior published as a measurement.

  [T] for each input of each safety net.
- **S2 MUST. No aircraft and no alert is removed silently.**
  - Every exclusion has a named count: filtering, gating, a ground mark, a capacity, a refusal or a
    suppression.
  - Every count reaches a published state (degraded or unavailable) that the controller can see.
  - A count kept only in a log or a statistics structure does not satisfy this rule.

  [T]
- **S3 MUST. Doubt travels with the data.** Coast, uncertain, unconfirmed move, unconfirmed
  identity, ground unknown, altitude unknown, rate unknown and stale are carried from the tracker
  to both safety nets and the display. None of them is dropped or upgraded on the way. [T]
- **S4 MUST. Worse input never hides an aircraft or an alert.**
  - An end-to-end test runs recorded traffic. It degrades one input at a time (quality, altitude,
    rate, position accuracy, ground state, data age, a missing feed) and checks the result.
  - The set of tracked aircraft and raised alerts may grow, or the published state may degrade.
  - The set may never shrink silently.

  [T]
- **S5 MUST. Safety parameters are never invented.**
  - Separation minima, look-ahead times, clearances, corridors and their units come from an
    issued, verified adaptation, and each cites its source.
  - A session without a verified adaptation refuses to start, or runs as a declared synthetic
    session that says so on the display and in its published state.
  - A plausibility floor rejects any value that can only be a unit error.

  [T]
- **S6 MUST. Product code is reached by the product.**
  - API that no product path calls is removed or wired in.
  - A test of a path the product cannot reach does not count as evidence.
  - A document claims only behaviour the code has.

  [R]; a reachability report is planned as [M].
- **S7 MUST. Every dataset is current.**
  - Each input that carries a validity period is checked against the session time: AIRAC
    airspace, the obstacle file, MVA charts and weather observations.
  - Data outside its period is refused, or published as degraded.

  [T]
- **S8 MUST. A partial input is not presented as complete.**
  - A file or feed with refused records is accepted only with the refusal count carried into the
    product and published.
  - A critical file with any refused record refuses the build or the load, unless an operator
    accepts it explicitly, and that acceptance is recorded.

  [T]

## A. Data layout

- **A0 MUST.** `unsafe` is forbidden in every crate except the shell packages listed in
  `tools/oa-trace/src/classcheck.rs`. In those packages it is confined to one named module. Each
  `unsafe` block is minimal, carries a `// SAFETY:` comment stating its invariant, and is reviewed
  line by line. The checker holds the exact inventory, and the inventory is not repeated here. [M]
- **A1 MUST.** Records are plain data: fields, derives and constructors that only assemble
  fields. Behaviour lives in free functions.
  - Exception (A1.1): a validated value type, such as a coordinate, may keep private fields, a
    checked constructor and plain accessors.
  - A subsystem with precomputed state is a subsystem under D5, not a record.

  [R]
- **A2 MUST.** Anything that can occur more than once is stored and processed as a collection. [R]
- **A3 DEFAULT.** Hot collections are structs of arrays. [R]
- **A4 MUST.** References between records are typed index newtypes (`TrackIx(u32)`). There are
  no references, `Rc` or `Arc` between records. [R]
- **A5 MUST.** An index never leaves the module that owns its array. Across a boundary, pass a
  value or a stable identifier. [R]
- **A6 DEFAULT.** Booleans and sparse flags are stored out of band (bitsets), not as padding in a
  hot struct. [R]
- **A7 MUST.** Every hot struct asserts its exact size at compile time:
  `const _: () = assert!(core::mem::size_of::<T>() == N);`.
  - A struct is hot if it is held in a collection that is read or written on every cycle or every
    update.
  - Hot structs are `#[repr(C)]`. The asserted size is the real size, and any padding is named in
    a comment.
  - A7.1: raising a size is recorded with its reason.
  - A7.2: a struct that is not hot (configuration, startup loading, a per-call temporary) may
    waive the guard with `// A7.2:` and the reason. A false waiver on a hot struct is a defect.

  [M] the compiler, for the guard; [R] for hotness.
- **A8 MUST.** Content-identified data (adaptation snapshots, recorded inputs, built models) is
  keyed by its SHA-256 and verified on load. [T]
- **A9 DEFAULT.** Positions, altitudes and times that cross a component boundary, are compared
  across components, or are hashed, use fixed-point integers. These include 1e-7 degree, feet and
  nanoseconds. Filter state inside a component may be floating point under B6 and B8. [R]

## B. Purity and the core/shell split

- **B1 MUST.** Every unit of code is core (pure) or shell (impure). The crate declares its class
  in `Cargo.toml` (`core`, `shell`, or `split` with `src/core/` and `src/shell/`). [M] `oa-trace`
- **B2 MUST.** Core functions are pure. Tracking, correlation, prediction, conflict detection and
  display-list construction are core. [M] B8 scan
- **B3 MUST.** All I/O (network, disk, screen, clock, randomness) is shell, and thin. [M]
- **B4 MUST NOT.** Core code does not know about the network, the renderer or a clock. Time is an
  input. [M]
- **B5 MUST.** Data crosses the core/shell boundary as plain values. No callback, trait or bound
  in core's public interface lets the shell inject behaviour. The allowlist
  `tools/oa-trace/core-callbacks-allowlist.txt` gives a reason for each entry. [M] `oa-trace`
- **B6 MUST.** Any run replays bit for bit from its recorded inputs, on every supported
  architecture. Wall-clock measurements are never part of a hashed output. [T] golden digests on
  x86-64 and aarch64
- **B7 MUST.** Where code lives states its class. Shell code does not extend core types. [M]
- **B8 MUST.** Core code uses only the allowed `core`, `alloc` and `std` modules. It reaches no
  platform maths: floating-point functions come from `oa-math` and `oa-ieee`. It holds no addresses
  and no target-dependent code. Floats that are hashed or written are canonicalised first. The
  checker holds the allowed lists and documents its lexical limits. [M] `oa-trace` B8 scan
- **B9 MUST.** A crate not yet split is listed in `tools/oa-trace/unsplit-allowlist.txt`. The list
  only shrinks, and so does each crate's platform-float budget. [M]
- **B10 MUST.** Core crates are `no_std` outside tests. The only exception is `oa-ieee`, which
  exposes exactly `sqrt`, `floor`, `ceil`, `trunc` and `round`. Core and split crates carry the
  pointer-width guard, and the wasm32 exceptions are listed in the checker. The toolchain is
  pinned in `rust-toolchain.toml`, and every CI step names its toolchain. [M]

## C. Memory and work

- **C1 MUST.** The real-time core allocates only during initialization. [T] counting allocator (C5)
- **C2 MUST.** Every collection has a named capacity, taken from configuration or a constant.
  - The analysis that sizes the capacity sits beside the constant or the configuration default.
  - Reaching capacity is a defined state: it is counted and published (S2). It is never a
    reallocation, a panic or a silent drop.

  [R] for the analysis; [T] for the behaviour at capacity.
- **C3 DEFAULT.** Per-cycle scratch space is preallocated and reused. [R]
- **C4 MUST.** Every subsystem owns its memory. [R]
- **C5 MUST.** Real-time core tests run under a counting allocator that fails on any allocation
  after initialization. [T] `validation/oa-alloc-check`
- **C6 DEFAULT.** Shell and offline tools may allocate, bounded by declared input limits. [R]
- **C7 MUST.** Work is bounded, not only storage.
  - A loop whose length comes from input runs against a named budget.
  - The budget is checked before the work, or as it proceeds.
  - No input can make work grow faster than linearly in its size unless that is stated and
    bounded.

  [T] adversarial inputs

## D. Module boundaries

- **D1 MUST.** Modules are drawn around decisions likely to change. These include each input
  format, the adaptation source, the renderer, alerting parameters and the recording format. [R]
- **D2 MUST.** Modules are deep: a small interface over a substantial implementation. [R]
- **D3 MUST.** Wire formats and file layouts appear in no other module's signatures. [R]
- **D4 MUST.** Strong coupling (layout, packing, index meaning, ordering) stays inside one
  module. [R]
- **D5 MUST.** Encapsulate subsystems, not records. [R]
- **D6 MUST.** Features are vertical slices. [R]
- **D7 MUST.** A released interface is never broken. The published interfaces are the display
  interface (`docs/interface`), the configuration format and the record formats. Within one
  interface major version, a released field is never removed, moved or given a new meaning, and
  additions come only with a new minor version that older readers skip. [R] until the first
  release; from then [T], with every earlier release's conformance vectors run against the
  current engine.
- **D8 MUST.** Nothing outside D7 is a published interface. Crates, functions, internal types and
  file layouts may change in any release, and an integrator who depends on them is not
  protected by D7. [R]
- **D9 MUST.** A facility differs only by its adaptation data. No code is specific to a facility,
  and no facility runs a fork. [R]

## E. Failure and isolation

- **E1 MUST.** Subsystems communicate by plain-data messages through bounded queues. [R]
- **E2 MUST.** A failed subsystem degrades its own output visibly, and nothing else. [T]
- **E3 MUST.** Errors are explicit in signatures. Outside tests, nothing may panic:
  - no `unwrap` or `expect`;
  - no unchecked indexing;
  - no `panic!`.
  Overflow-prone arithmetic is checked or saturating. [M] clippy denies
- **E4 DEFAULT.** Common cases are ordinary results, not errors. This never hides a fault that
  must be seen. [R]
- **E5 MUST.** Data that fails validation is refused and counted, never passed on. Data that is
  valid but ambiguous is not invalid: E7 applies. [T]
- **E6 MUST.** Nothing is substituted or omitted silently. S1 and S2 are this rule's
  safety-critical form.
  - Every skipped, refused or excluded item is counted under a named reason, and every reported
    rate states its denominator.
  - When several inputs describe one thing, a stated rule that does not depend on input order
    chooses between them, and a real conflict is reported. [T]
- **E7 MUST.** Identity needs positive evidence: a full identifier. Proximity or matching text is
  not identity. Where identity cannot be settled, both candidates are kept and the ambiguity is
  shown on the target. Hiding an aircraft is worse than showing it twice. [T]
- **E8 MUST.** Arithmetic on values from input or configuration is checked before it can
  overflow, wrap or truncate. Float-to-integer casts handle NaN and range explicitly. [T] and
  clippy arithmetic and cast lints on input crates

## F. Dependencies and simplicity

- **F1 MUST.** There is no code from outside this repository unless it has a written justification
  and the owner's approval. The only candidates are proven cryptography, entropy, and the minimal
  platform layer. [M] dependency check
- **F1a MUST.** A dependency on another workspace crate has a one-line reason in `Cargo.toml`
  and passes the layering check: no cycles, and no core-to-shell dependency. [M]
- **F2 MUST.** Prefer `const` evaluation and the standard library. [R]
- **F3 MUST NOT.** Nothing hides control flow or cost: no hidden operator work, `Deref`
  tricks, allocating conversions or control-flow macros. [R]
- **F4 DEFAULT.** Do not abstract early. [R]
- **F5 MUST.** A slice is not done until A3 and A7 are met. [R]
- **F6 MUST.** The core depends on nothing beyond the Rust standard library. Any unavoidable
  outside code runs in its own adapter process behind our own message format. [M]
- **F7 MUST.** Functions are short enough to review whole.
  - New and changed functions stay within 100 lines and a cyclomatic complexity of 15.
  - Existing longer functions are listed in a baseline that only shrinks.

  [M] clippy `too_many_lines` with the ratchet baseline in `.github/quality/`. The threshold in
  `clippy.toml` is 150 today and drops to 100 as the baseline shrinks. Complexity is [R] until a
  mechanical check exists.
- **F8 MUST.** No Rust file over 2,000 lines grows, and no other Rust file passes 2,000 lines.
  `tools/check_size.py` enforces this with the baseline in `.github/quality/`. [M]

## G. Measurement

- **G1 MUST.** Performance claims are measured, with the run identified. [R]
- **G2 MUST.** Profile before tuning, and stop when the cost is trivial against the deadline. [R]
- **G3 RETIRED.** Merged into G2.
- **G4 MUST.** No optimization breaks another rule. [R]
- **G5 MUST.** Every real-time path has a stated deadline, and its worst case is measured
  against it. [T]
- **G6 MUST.** A measurement cannot flatter its subject.
  - A run that loses work does not pass.
  - A metric is defined before its result is read.

  [R]

## H. Process

- **H1 MUST.** Every change is checked against this ruleset. A MUST violation blocks it. [R]
- **H2 MUST.** A DEFAULT is overridden only by a comment at the site naming the rule and the
  reason. [R]
- **H3 MUST.** Rules change by deliberate edit of this document. A change to a rule's meaning
  updates its enforcement in the same change. [R]
- **H4 MUST.** This document, [REQUIREMENTS.md](../REQUIREMENTS.md) and the hazard log are the
  source of truth. Where code disagrees with them, the code is wrong until they are amended. [R]
- **H5 MUST.** Main receives only a commit whose exact SHA passed every CI gate, including the
  proof suite. [R] by the landing procedure, which checks CI on the exact SHA before a
  fast-forward push. Branch protection is to be added as [M].
- **H6 MUST.** Product documents are current, accurate and succinct. History belongs in version
  control and the evidence repository, not in product documents. [R]
