# Migration

## H2 normalized migration-shadow event comparison (oa-migration-shadow)

- **OA-MIG-401** The shadow comparator compares two normalized event streams.
  - **Event families:** handoffs, point-outs, sector assignments, flight-data amendments and
    alerts.
  - **Binding.** Both streams must name the same function, scope and half-open UTC window. Each
    stream states its per-family coverage and its source-epoch hash.
  - **Keys and clocks.**
    - Events are paired by stable business keys that the caller supplies. Each side keeps its own
      source row identities.
    - Source-event time and observed/receive time are kept apart.
  - **Policy.** `M4-H2-EXACT-1`: a 0 ns time margin and exact values.
  - **Fields.** `FIELD_PROJECTION_VERSION` 1 requires every field the family defines on each
    pair. A field stated as absent is different from one omitted. An omitted field is
    unobservable, even when both sides omit it.
  - **Reported explicitly, never dropped:**
    - a missing, invalid or ambiguous key;
    - a missing time;
    - an invalid or unsupported record;
    - a row outside the window;
    - a duplicate key;
    - out-of-order events;
    - an unknown or absent field;
    - a mismatch;
    - a one-sided record;
    - a family with no events.
  - **An empty family** is not evidence that the systems agreed.
  - **Capacity.** Output capacity and the record and field caps are checked before any work.
- **OA-MIG-402** The comparator makes no claim it cannot support.
  - **Not claimed.** It does not generate an ERAM reference or infer controller intent. SFDPS
    replay is not treated as independent ground truth.
  - **Missing data.** Missing legacy alert observations are unobservable, never agreement.
  - **Defaults.** Only an exact pair is equivalent. Every mismatch or unobservable result is
    unresolved, and blocks.
  - **Review.** A `better` or `worse` judgment must bind:
    - the exact pair and its source identities;
    - both source-epoch SHA-256 values;
    - the policy, function, scope and window;
    - a recognised reviewer role;
    - the SHA-256 of an evidence artifact, which the evidence-package verifier resolves.

    A review cannot clear incomplete coverage or out-of-order streams.

## Migration swap-unit lifecycle (`oa-migration`; H1)

- **OA-MIG-101** The migration lifecycle evaluator advances a function from one shadow-to-primary
  rung (S0–S5) to the next only on bound evidence and named authority.
  - **Binding.** Every swap unit, evidence item, dependency receipt, approval and audit event is
    bound to the exact function, scope, window, policy version and source-epoch digest.
  - **Evidence.**
    - Metric evidence has its own observation interval, so earlier S0/S1 observations can qualify
      an S2 window.
    - A sample count can never exceed its denominator.
    - From S2 to S5, evidence also binds the originating unit, the stage's actual activation and,
      when continued, the exact prior-unit receipt.
    - An evidence interval cannot start before activation or run past the originating window.
  - **Windows.**
    - S0→S1 may be prepared before its window. S2–S5 activate only within the declared half-open
      window.
    - S3 and S4 need unit windows of at least 48 hours and 7 days, and evidence of that length to
      leave them.
    - Longer exposure uses a new window plus a receipt from the successful prior transition.
  - **Advancing.** Only adjacent rungs. Missing, stale, out-of-scope, failed or over-cap evidence,
    or missing or rejected authority, refuses without advancing.
  - **Authority.**
    - Promotion needs distinct facility-supervisor and independent-assessor principals.
    - S5 also needs a separate facility-retirement authority, and never happens on a timer alone.
  - **Rollback.** Each transition policy declares its rollback triggers (blocking differences,
    controller requests, health faults), the permitted roles and a response-time target.
  - **Limits.**
    - The caller supplies the evaluation time and keeps the audit events.
    - Handles identify external records but prove neither their content nor a principal.
    - The evaluator never connects to a live system, never selects an output, and never claims
      that an output switched.

## Migration output selector (H1, H5)

- **OA-MIG-201** `oa-migration-switch` is a zero-dependency, recorded/synthetic-only core. Its swap
  unit is the exact function/scope/half-open-window tuple plus bound policy/source-epoch digests;
  it has no network, file, clock, or live-system interface.
- **OA-MIG-202** The state mirror accepts only bounded, sorted, unique snapshots whose unit, policy,
  side, source epoch, state version, sequence, time basis, family coverage and health validate.
  Partial, missing, unsupported, unknown, stale, duplicate, out-of-order, or gapped evidence refuses.
- **OA-MIG-203** Reconciliation compares sorted full 32-byte business keys and each declared
  consumer projection for tracks, flight data, handoffs and alerts, including active,
  acknowledged and suppressed alert state. Each row's field-presence mask must match the
  schema-bound policy mask and its canonical projection digest must be present. Side-local source
  identities are retained as provenance and are not cross-side matching keys. This compares only
  the declared operational projection; it does not claim identical internal filters or algorithms.
- **OA-MIG-204** A readiness token binds the exact unit/policy, both source epochs, state versions
  and sequences. An accepted opaque M1 S1 Advisory → S2 Window result creates one reusable window
  grant bound to the same unit, policy/source digests and evidence/approval handles. Every candidate
  re-entry requires a new replay-checked M2 intent bound to a current readiness generation; the M1
  lifecycle transition is not repeated for each switch. Rollback requires a
  fresh legacy mirror and typed, role-allowed rollback event with an explicit current legacy-health
  and source-availability observation bound to the mirrored epoch/version/sequence. These supplied
  observations are not authenticated by the core and do not certify live source health; no caller
  Boolean or count alone certifies readiness.
- **OA-MIG-206** `authorize_window` consumes `oa-migration::TransitionResult` directly and refuses a
  refusal, wrong stage edge, wrong unit/window, policy/source/evidence mismatch, or invalid declared
  principal identifiers. A distinct opaque M2 `PromotionIntent` is created for each re-entry from
  the current readiness token, increasing action sequence, event key, and the same supervisor ID
  bound by the M1 grant; role must be allowed by M2 policy. Selection rechecks the exact grant,
  readiness epochs/versions/sequences, policy handles, intent sequence and time. The trace records
  the M2 intent event key/action sequence and the reused M1 window sequence separately.
- **OA-MIG-207** Caller-built M2 promotion receipts are removed. Synthetic regressions exercise
  wrong-window/policy/source M1 results, refused M1 results, wrong or mismatched M2 intents, stale
  readiness epochs, replay after rollback, and the compile-time opacity of M1 `TransitionResult`.
  Numeric principal IDs and external record handles are declared inputs, not cryptographic
  authentication; neither layer proves live approval, evidence contents, or operational authority.
- **OA-MIG-205** The trace records deterministic decision timestamps and selected-output transitions.
  The endpoint class binds the terminal/en-route update interval and the model records consumer
  route identity and sequence/timing observations. Each promotion trace record preserves the M2
  intent sequence/event key and M1 window-grant sequence independently; rollback records have no
  M1 grant sequence, and rollback event keys cannot be reused within one selector. Promotion
  reserves the final trace slot for immediate rollback; once the fixed trace is exhausted, further
  promotion refuses. These are
  recorded inputs; the core does not route payload bytes or prove a downstream system received
  them. This does not prove availability, controller authorization, or operational cutover. H5
  continuity requires separate measured drill evidence from source-backed consumer observations.

- **OA-MIG-208** Before each candidate selection or rollback, the selector appends one bounded plain
  coordination record for every configured interfaced facility, binding the recipient, unit,
  output sequence, transition time, source/destination and reason. The records are appended before
  the selected output changes. Promotion refuses unless capacity remains for both its own records
  and the immediate rollback records for every recipient; coordination-capacity refusal leaves the
  selected output and trace unchanged. This core only produces local records: it does not send
  messages, contact facilities, or prove acknowledgement. Facility IDs are nonzero, unique and
  bounded at selector construction; an empty set means no interfaced facility was configured for
  that unit.

## Migration safety evidence package

- **OA-MIG-602** The generated package carries source hazard IDs and mitigations, shadow rows with
  every non-equivalent outcome and its review classification/reference, shadow/live exposure,
  quarantine/rollback events, and reported H5 flip/rollback drill metrics. Review must bind the
  exact comparison, source identities, policy, function, scope, window, source epochs, reviewer
  role and evidence hash; unresolved, worse, pending or unverified references block completeness.
  Fewer than 100 drills reported as recorded-traffic drills with a hash-verified artifact remain
  explicit; the label and claim that the artifact represents a performed drill are not authenticated
  by this tool. Unassessed ICD limits, missing/unknown fields, and any unverified source claim also
  remain explicit. The output is evidence organization for human
  assessment only: it is never FAA approval, a safety-acceptance decision, or promotion authority.

### NIST SP 800-53 Rev. 5 HIGH control evidence map

- **OA-E1-002** A control may be `implemented` only with an exact existing Rust test or named CI
  job/step reference, and `oa-trace` verifies those references. A CI step counts only if it has no
  step-level `if:` and no `continue-on-error: true`. `partial`, `planned`, and
  `inherited` records state missing facts; facility/hosting inheritance remains unverified until
  the responsible provider and boundary evidence are identified. These engineering dispositions
  are not compliance findings, an ATO, or FAA authorization.

### A facility is its adaptation

- **OA-MIG-501** No product source names a facility: no center, TRACON or airport identifier in a string of the
  product's Rust code, and no center code in the name of an item of it. A facility differs from another by its
  adaptation and what the run is given. `.github/scripts/check_facility_code.py` reads the sources in CI and in the local
  checks and fails on one. A line that must name one carries `// facility-allow: <why>`; the count of them is fixed in
  the script, and one that covers no name fails.
  - **Source.** Ours (row w5-14: a second facility loads with no code change).
  - **Limits.** Tests, the measurement and grading tools, and the demonstration are not read. It does not see a bare
    three-letter airport name, a TRACON name that is a word of another meaning (`SCT`, `D10`), `KIND`, or a facility's
    coordinates.
  - **Hazard.** `HZ-AIRSPACE-001`.
  - **Tests.** `.github/scripts/test_check_facility_code.py`.
- **OA-MIG-502** A session on an adaptation package starts its scope at the middle of the box around its own center's
  boundary, or around a terminal facility's airports, with a range that holds all of it, not under 60 NM nor over the
  scope's 20,000 NM. A package with no such boundary starts no session, and the refusal says so. An overview or detailed
  review view has the same centre and its own 180 NM; an airport view is at its airport.
  - **Source.** Ours (row w5-14: a second facility loads with no code change).
  - **Limits.** The box is over the center's low and high boundaries: its flight information region, oceanic control
    areas among it, is not taken in. A run on a model snapshot or the built-in made-up model starts where it did. A
    replay of a log of rules before 23 on a package says that its picture differs.
  - **Hazard.** `HZ-AIRSPACE-001`.
  - **Tests.** `tools/oa-regional-session/src/start_view_tests.rs`.

### The switch-over of a session

- **OA-MIG-503** A console session started with `--cutover N` and a sector config is a switch-over: each sector has one
  source, legacy or this system, and starts on legacy. `CUTOVER <sector>` gives a sector to this system and `ROLLBACK
  <sector>` returns it, both from position N, which holds the configure role. Each order is an input of the log, part of
  the saved state and a `MigrationFlip` or `MigrationRollback` record on the entry chain, so a replay and a standby that
  takes over serve the same sources. A cutover takes effect only once its record is on the chain. A rollback is refused
  only for the role, for a time in a sealed window, or from a display that does not hold the entries: it takes effect
  at once with the chain not answering, the input log stopped, the engine failed, the journal full or, in a session that
  has just gone on from another, before its first frame (dated by the last second the session knows). Its row says what
  was not recorded, and the record follows if it can. An engine that goes on from another, by a takeover or a restart,
  reads the old entry chain: a rollback that is the chain's last order for a sector, and that the input log did not
  bring, is given again with the same position and time, and said on a console row. A cutover on the chain that the log
  does not hold is not given, and said. `SECTORS` lists each sector's source.
  - **Source.** Ours (row w5-14: cutover and rollback per sector).
  - **Limits.** A display sends the same orders as entry requests 64 and 65. The position is named at
    the start and not authenticated. A rollback that neither the chain nor the input log took, which needs both to fail
    (the log stopped or its disk gone, and the chain not answering until the engine died), is in no file, and the engine
    that goes on serves what the log says. So does one that cannot read the old chain, which it says. A replay of the log
    alone does not have a rollback given after the log stopped.
  - **Hazard.** `HZ-CUTOVER-001`.
  - **Tests.** `tools/oa-regional-session/src/source_order_tests.rs`,
    `tools/oa-regional-session/src/operator_served_tests.rs`.
- **OA-MIG-504** Each frame of a switch-over says that it is one and names the source of each sector, and while a sector
  of the scope is on legacy (of the config, where the scope holds no known sectors) it has a required status that names
  them. A display shows that status, sets the word `LEGACY` at each target of a flight of a sector on legacy, and, for a
  sector it draws whose source the frame does not state, says `SOURCE NOT STATED - DO NOT WORK` and sets `NO SOURCE` at
  its targets. A frame of a session that is no switch-over is as it was.
  - **Source.** Ours (row w5-14: cutover and rollback per sector).
  - **Limits.** A flight with no target drawn (the coast list, the flight lists) has no word, and neither has one whose
    owner the frame does not give. The word is not in the presentation report, so the conformance kit checks the status
    and not the words. A display made before these records draws the status, as it draws any status it does not know,
    and no words.
  - **Hazard.** `HZ-CUTOVER-001`.
  - **Tests.** `tools/oa-regional-session/src/operator_served_tests.rs`,
    `crates/oa-reference-display/src/source_marks.rs`, `crates/oa-reference-display/tests/source_marks.rs`, the kit
    scenario `switch_over`.
- **OA-MIG-505** A cutover of a sector on legacy is refused unless legacy's newest statement of it is at most 30 s old by
  its own second against the session's clock, and holds what this system does. With `--legacy FILE` the console reads the
  file as it grows: a statement is a line `LEGACY <sector> <second> <rows>`, that many lines
  `<callsign> <code|-> <owner> <handoff to|-> <altitude|->` (a four-digit octal code; feet, `<low>B<high>`, `VFR` or
  `VFR/<feet>`), and a line `END`. It is taken whole or not at all: one cut short, with a row that does not parse, over
  256 rows or 96 bytes a line, out of order or from ahead of the clock is refused, counted and said, and the one before it
  stands and ages. What is taken is logged, so a replay does not open the file. Flights are matched by callsign and code
  both; one of the two matching alone is a difference of its own, and so is another owner, handoff or assigned altitude.
  A refused cutover says each flight and what differs. `CUTOVER <sector> ACCEPT <callsign>...` takes the differences of
  those flights (by the address, or else the code, for one with no callsign), and its audit record names them. A flight legacy holds and this
  system does not is never accepted, nor are two flights of one callsign, which cannot be told apart. A rollback is never
  refused by any of this.
  - **Source.** Ours (row w5-14). The 30 s, the 256 rows and the 96 bytes are this system's own numbers; no standard
    gives them.
  - **Limits.** The statement is one file's word: nothing authenticates it, and nothing here reads legacy's own feeds into
    it. A flight whose plan is over in every view is not compared. A flight's owner is compared with legacy's by the sector
    config's names. An entry request carries the accepted callsigns after the sector's name.
  - **Hazard.** `HZ-CUTOVER-001`.
  - **Tests.** `tools/oa-regional-session/src/sectors/legacy_tests.rs`, `tools/oa-regional-session/src/legacy_feed_tests.rs`,
    `tools/oa-regional-session/src/source_order_tests.rs`.
