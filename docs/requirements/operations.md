# Operations

## I1/I2 — Read-only Tech Ops evidence core (oa-techops)

This core is a pure bounded comparator for normalized status evidence. It does not collect live
telemetry, authenticate reporters, expose a GUI or control interface, run PVER stimuli, create
certification records, or certify service. Identities and limits are compared as caller-supplied
claims; a match is explicitly unverified.

- **OA-TECHOPS-001** The expected processor inventory is bounded and duplicate expected identities
  are refused. Every expected processor has a result, including absent processors; unexpected
  report identities are counted separately and never added to the expected denominator. Epoch
  history is an explicit input: absent history is `INCOMPLETE`, and a regressed epoch is named as a
  mismatch.
- **OA-TECHOPS-002** Each expected processor and performance window supplies an independent
  half-open sequence interval. The evaluator reports expected, unique, missing and duplicate
  sequence counts, plus out-of-order sequence/time, outside-window, stale, future and telemetry-loss
  findings. It does not infer an expected population from received rows.
- **OA-TECHOPS-003** Source, epoch, clock domain, release-manifest, firmware, running-image, loaded
  adaptation and on-disk adaptation claims are compared exactly. A mismatch remains named and
  counted. Even complete equality yields `ClaimsMatchUnverified`, never `PASS`, because this core
  has no authenticated evidence or profile authority.
- **OA-TECHOPS-004** A metric window retains its profile/metric/processor/epoch/clock identity,
  expected sample denominator, received/unique/missing counts, freshness and loss findings, observed
  maximum and caller limit. Missing or invalid evidence prevents a complete result; a complete
  reported exceedance is labeled unverified.
- **OA-TECHOPS-005** Inventory, report-row, metric-row and per-window sequence caps are checked
  before scanning or bitmap initialization. Invalid time/window contracts, duplicate expected IDs,
  over-capacity inputs and arithmetic overflow return explicit refusal errors without partial PASS.
- **OA-TECHOPS-006** UTC/GPS conversion uses the IERS positive-leap history, represents the
  2016-12-31 leap second distinctly, and refuses invalid leap labels. Daily clock comparison takes
  processor UTC samples, GPS-derived reference samples, the UTC day and alarm limit as explicit
  inputs; it reports missing, duplicate, unexpected, unavailable and invalid evidence and never
  reads a host clock or treats missing reference data as zero offset. Caller-supplied reference age
  is checked against an explicit freshness bound. `parse_ubx_nav_timegps` accepts one bounded
  UBX-NAV-TIMEGPS frame, verifies checksum and validity fields, checks the reported leap value
  against the pinned IERS table, and returns a GPS reference for the same comparison API; it does
  not authenticate the receiver or prove live source provenance. Conversion refuses beyond the
  published leap table's confirmed horizon. Results remain unverified claims about supplied sources.

## L23 I2 — Monitor/control model (oa-techops)

This bounded model consumes plain values prepared by adapters. It does not collect telemetry,
authenticate users or reports, persist an audit log, render a display, or connect to an RMM service.
The L13 role registry is not yet landed; roles below are plain caller-supplied categories only.

- **OA-L23-001** A bounded service/processor snapshot uses `(kind, parent_service_id, resource_id)`
  as the complete identity and preserves each resource's parent,
  service, reported state, reason, timestamp and clock domain. Fresh values retain `Up`, `Degraded`,
  `Down` or `Unknown`; stale, future or incomparable timestamps become `Unknown` with an explicit
  stale/clock reason and are never converted to `Down`. A view reports bounded total, unknown and
  degraded counts. `inventory_resource_inputs` converts an actual `assess_inventory` result into
  these values, preserving the service evaluation time and each processor's newest valid sample
  time in the assessment clock domain; missing or incomparable times remain Unknown. Numeric IDs
  may be shared across resource kinds, while a duplicate full identity is refused before output is
  written. Absence is Unknown.
  The `oa-safety::NetStatus` shell adapter is not integrated because the regional-session →
  oa-techops F1 link is still pending; this crate does not claim that safety-net wiring is complete.
- **OA-L23-002** Alarm instances bind the full resource identity `(kind, parent_service_id,
  resource_id)` and preserve severity, raise time, clear time and acknowledgement time
  in one explicit caller-supplied monotonic clock domain. A repeated active observation for the same
  instance does not raise it again; clear is idempotent, and a cleared instance cannot be re-raised.
  Operate and Configure categories may acknowledge an active alarm instance once. Clear before
  raise, clear before acknowledgement, acknowledgement before raise, or a clock-domain mismatch
  is refused without changing the alarm record.
- **OA-L23-003** The plain role enum is `Monitor`, `Operate`, or `Configure`: all three can view,
  Operate and Configure can acknowledge, and only Configure can validate threshold changes.
  Threshold configuration is bounded to p99 latency limits from 1 ms through 60 s and tracks-per-scan
  limits from 1 through 1,000,000. A plain event-intent value can be produced for adapter-side audit
  wiring; it is not authenticated or durable evidence.
- **OA-L23-004** A B3 latency claim retains caller-supplied p50, p95, p99, maximum, tracks per scan,
  sample time and clock domain. The model rejects unordered percentiles, stale or incomparable
  samples, and claims exceeding configured p99 or tracks-per-scan limits. Claims remain unverified;
  no latency, track count, clock, or authority is synthesized.
- **OA-L23-005** Resource and alarm input/output state are fixed-capacity and refuse excess work
  before partial status. The respective caps are 256 resources and 256 alarm instances. No display or
  Remote Maintenance Monitoring integration is implemented; RMM remains UNMET.

## Privileged action audit log (E3, I10)

- **OA-AUDIT-001** Each audit record binds a positive principal ID, one declared registry role,
  action code, bounded ASCII target, positive caller-supplied nanosecond timestamp, bounded opaque
  details, sequence number and previous digest. New logs are version 2 (variable length, little-endian
  integers): the domain `OA-AUDIT-CHAIN-V2\0`, the version byte 2, the sequence, time and principal (u64
  each), the role, the action, the target length (u8) and the target as long as that, the details length
  (u16) and the details as long as that, the previous digest (32 bytes), the digest (32 bytes) and the
  record's own length as a u32. The digest is SHA-256 over every byte before the digest field, lengths
  included, so a cut or altered length does not hash to its digest; the closing length is not hashed and
  must equal the record's size, which is how the last record of a file is found from its end. A record is at
  most 20,692 bytes (a full target and full details) and at least 117 (a one-byte target, no details); a
  controller entry measured on a console run takes about 320 bytes where a V1 record took 20,688. Version 1 (fixed-width fields, zero-padded target and details, domain
  `OA-AUDIT-CHAIN-V1\0`, digest over the full encoding with the digest field zeroed) is still read and
  verified by `verify`, `read_records`, the watcher and `oa-audit-verify`, and is never appended to: an
  append to a V1 file is refused (`LegacyFormat`), and the console refuses to start on one (MSG-536). The
  format of a file is the one its first bytes name. The first sequence is 1
  with an all-zero previous digest; each following sequence increments by one and binds the prior
  digest. No alternate encoding is accepted.
- **OA-AUDIT-002** The registry allows `monitor` to verify records, `operate` to release quarantine
  items and submit vulnerability intake, and `configure` to issue adaptations, certify, flip or
  roll back migration output, and disposition vulnerability findings. `operate` and `configure`
  may perform runway assignment, alert-acknowledgement, controller-entry and session-change actions. Higher roles may perform
  lower-level actions; a lower role is refused before
  the action commit. Principal IDs, role claims and timestamps are caller inputs; this registry
  provides no login, credential check, authenticated origin or authority validation.
- **OA-AUDIT-003** The shell log uses an OS-held nonblocking exclusive
  lock on the opened log descriptor. Lock contention fails closed; closing the descriptor releases
  the lock, so no stale sidecar lock needs recovery. Before appending, the shell checks that the log
  ends in a whole last record, found by its closing length, that is the supplied count's record and
  carries the supplied tail, and that follows the record before it in the chain (that record is read
  too, for constant work per append); a change to an earlier record is found by full-chain verification when the log is
  read or verified. It writes only at EOF, syncs the record before returning a plain receipt value
  (and the containing directory on the append that creates the log), and fails closed on I/O, lock or sync errors. A privileged mutation must
  consume the matching receipt value before commit; audit failure cannot invoke or commit that
  mutation. The value is not unforgeable or authenticated; principal and role claims remain caller
  inputs.
- **OA-AUDIT-004** Verification checks records in sequence and reports the first malformed,
  reordered, altered, deleted or truncated record. Every verify/read/append operation requires the
  caller's trusted expected record count and tail digest and refuses a shorter or longer log than
  that checkpoint. `oa-audit-verify` reports the first broken sequence and requires the checkpoint
  on every invocation. The log has no cap on its record count (the sequence is a u64 and verification streams from the first record); `MAX_RECORDS` (65,536) is what one watcher poll verifies. A write that fails part way is cut back to the checkpoint's length. Entries the log could not record are counted with the times of the first and last, and when it takes an entry again a `ChainGap` record (action 12) carrying the count, the two times and the time of resumption is written ahead of it in the same append. This detects changes relative to the
  supplied checkpoint; a hash chain alone does not prevent full history rewriting together with
  replacement of that checkpoint, and it does not authenticate who wrote a record.
- **OA-AUDIT-005** Adaptation issue, certification, quarantine release, migration flip and
  migration rollback append a bounded record before committing their action. If a later action
  fails, its already-written intent remains visible for reconciliation; no failed action is
  reported as committed solely because an audit record exists. An adaptation issue that fails
  afterwards is followed by a second record, and the refusal gives the chain's new count and tail. When no
  manifest was made there is no package, and the record is `NOT ISSUED` with the number of the first and the
  reason. When the manifest was made and its write, its sync or the read-back failed, the package may be whole:
  the record is `NOT COMPLETED, DIRECTORY RETAINED` with the number, the manifest's SHA-256 and the reason, and
  the refusal says not to put that manifest in force. If the second record cannot be written either, the refusal
  says that the first stands uncorrected. The record of an issue also says whether the sources of its map were of
  one cycle, and which they were when `oa-adapt build --allow-cycle-mismatch` took different ones (OA-ASP-072): read
  from the snapshot, so nobody has to say it, and nobody can leave it out.
- **OA-AUDIT-006** Every audit-log read, append destination, and parent directory synchronization
  path is checked by the production `oa-sealed` guard before filesystem access; read and append
  descriptors are verified after opening, and no append bytes are written until the destination
  descriptor is verified. On Linux, append opens the destination through the retained verified
  parent descriptor using `/proc/self/fd`, verifies and locks that same descriptor, and syncs that
  same parent descriptor; its leaf open refuses symlinks with `O_NOFOLLOW`. Append refuses on
  platforms without this directory anchoring. A sealed-path refusal or descriptor-verification
  error fails the audit operation before the associated committed action.
- **OA-AUDIT-007** The core principal registry accepts the existing bounded
  `OACERT-LOCAL-PRINCIPALS-V1` two-column grammar and `OACERT-LOCAL-PRINCIPALS-V2` rows with an
  explicit enabled/disabled status. Both require unique positive canonical decimal IDs and one
  `monitor`, `operate`, or `configure` role. The fixed table admits at most 128 rows and the parser
  admits at most 64 KiB; malformed framing, duplicate IDs, unknown roles, invalid status, excess
  rows, and unknown or disabled principals are explicit refusals. Action authorization first
  resolves the principal, then applies the existing three-role action matrix. This is local role
  configuration only; it does not authenticate a login, credential, principal origin, or authority.
- **OA-AUDIT-008** The shell registry loader opens a regular file through the production sealed
  path guard, reads from the verified descriptor under the 64 KiB byte cap, rejects size changes,
  hashes the exact bytes, and compares them with an independently supplied expected SHA-256 pin
  before parsing. The registry bytes do not supply their own trusted pin. Path, descriptor, pin,
  framing, and parse refusals return no registry.
- **OA-AUDIT-011** `oa-audit-verify --watch` re-verifies the audit log every second against an
  external checkpoint.
  - **Checkpoint.**
    - An `OA-AUDIT-WATCH-V1` config holds a nonzero generation, the expected record count, the
      expected tail digest and `refresh_ms`.
    - It is read through the sealed regular-file API, twice from one descriptor, and refused if
      the two reads differ.
    - No head computed from the log is trusted.
  - **States.**
    - **Pending/unverified:** the checkpoint does not match, or the sequence is truncated at or
      before the expected count.
    - **Pending/incomplete:** the next record is partial.
    - **Broken record:** a record is malformed, reordered, altered, or has an invalid role. A role or
      action refusal is reported apart from other chain breaks.
  - **Alarms.**
    - A count or tail mismatch becomes a checkpoint-divergence alarm after three stable polls.
    - A quiet log is not stale.
    - With `refresh_ms` positive, the publisher must advance the generation as a heartbeat; 0
      turns the stale alarm off.
    - One alarm instance is kept per class. Chain, role/action, checkpoint and monitor-unavailable
      alarms clear only after a fresh exact verification. A stale alarm clears only when the
      refresh contract is met.
  - **Bounds.** 86,400 polls (24 hours); per scan, 65,536 records plus one, to detect an overlong
    log; 1 MiB of output.
  - **Limits.** The checkpoint, the principal and the publisher are claims; none is authenticated
    or HSM-backed. The watch is not a migration gate or a vulnerability monitor.
- **OA-AUDIT-012** The technician-shell `oa-certification techops-status` command uses the same
  bounded `WatchPoller` as `oa-audit-verify --watch` to poll the audit log against the exact
  operator-supplied sealed checkpoint config. It emits the typed verification state, active alarm
  rows and existing Tech Ops alarm transitions in bounded output; only exact count-and-tail
  verification reports a verified count, and no computed tail is accepted or emitted. One process
  retains the fixed poll,
  heartbeat, divergence and alarm-instance state; each invocation is limited to 86,400 polls,
  24 hours, 65,536 expected records per poll plus one overflow-detection record, and 1 MiB output.
  It exits 3 unless every poll ends verified (OA-CERT-011).
  A one-shot query is an observation, not continuous monitoring. The checkpoint publisher and
  principal origin remain unauthenticated caller claims, and this feature provides no RMM
  transport, persistent alarm history, authenticated identity, or migration gate.
- **OA-AUDIT-013** A partial trailing record in the audit log is a race with an append for two polls and an
  alarm from the third: the `WatchPoller` counts consecutive polls whose status is `IncompleteRecord`, and at
  three (`RACE_POLLS`, the same bound as the checkpoint-divergence debounce, because both are a reader
  catching an append half done and one append is a single write) raises the chain-broken alarm, critical, with
  the status still `IncompleteRecord`. A poll with any other status resets the count. The alarm clears only on
  a fresh exact verification (OA-AUDIT-011), so a log truncated or rewritten with a stray byte left after it
  cannot stay `pending` for good.
- **OA-AUDIT-014** The principal registry parser refuses a row that would be the 129th with
  `TooManyPrincipals`, before it moves any entry, whether the id of that row sorts before, between or
  after the ids already held, in both the V1 and the V2 format. A table of exactly 128 rows in any
  order is accepted; the refusal never depends on where the extra id sorts.
- **OA-AUDIT-015** Every action a person or maintenance takes that changes what the system does, and what its
  audit record is, is listed in `docs/safety/audit-coverage.json`, and `tools/check_audit_coverage.py` keeps
  the list true in CI.
  - **A row** names the action, its class, where it is in the code, where its record goes, whether the record
    comes before the effect, who the record names (a person, a position or nobody), what happens when the
    record cannot be written, and a test. An action with no record, or with less than it needs, is a row with
    the reason: a gap is never left out.
  - **The check fails** on a console word, a display request kind, a start option or an audit action that no row
    names; on a row whose file, function, word or test is gone; on an audit write whose failure the code drops,
    or tests and then does nothing about, and that is not listed with its reason; and on a program that turns
    the refusal of OA-AUDIT-017 off.
  - **What it sees.** It reads the source text: words, phrases, kinds and options in the arms of a match; options
    compared with a literal, looked for at the start of an argument or held in a constant; the variants of the
    logged inputs and of the audit actions; and the calls of the functions that write a record, by name, with the
    `run` of each family of commands. A new `append_*` or `record_*` function that writes records, in any file,
    must be made known to it.
  - **What it cannot see.** An action taken by a signal, by a key with no word, by an environment variable or by a
    file the program watches; a word or an option that a helper of a family's parser reads, unless the check names
    that helper; a phrase that differs from a known one only in how many values follow its words; an option whose
    text is put together or comes from a constant of another file; a result bound to a name and then not used, one
    that is the value of a block or match whose own result is dropped, or one that a closure or another function
    drops; a writer called through a pointer or under another name; a new function that writes records under a
    name of neither form. That a row's words about a record are true rests on the tests the row names and on
    review.
- **OA-AUDIT-016** Startup refuses an adaptation package whose manifest has no issue record (OA-ADAPT-003): no
  issuer or approver stands behind it. The run and the console write the startup refusal report, which says that
  the issue record is missing, tell the operator the same, and start nothing. Offline verification still reads such a package.
- **OA-AUDIT-017** A session with no entry chain refuses every controller entry by name (`NO AUDIT CHAIN FOR THIS
  SESSION`), before the flight changes. `oa-regional-session run` does not start on an input that holds
  controller entries without `--entry-audit FILE`, and says so by name; a chain that cannot start (the file
  already holds records, has one that does not verify, or cannot be read) stops the start of the run and of the
  console, and the file is not changed: a session never goes on with the chain of another start. A file whose first
  record was cut short by a crash holds none: the bytes are cut off and kept in `FILE.torn`, stderr says so, and the
  session starts on it. A recorded-hour input
  is not read ahead, so an entry in one is refused by the engine when it is met. Only test fixtures may take an
  entry with no chain, and the replay of a log from before this requirement, which says so by naming no rule
  (OA-REG-077).
- **OA-AUDIT-018** An entry record no one waits for that the chain does not take is counted, and the status strip
  shows `ENTRY NOT AUDITED n - REPORT TO TECHNICIAN` (status kind 30) from the next frame until it
  is acknowledged (OA-AUDIT-021). It is the refusal of an entry or of a command, at once or after it waited, the refusal that follows a
  record already on the chain, a command that took effect at once, an expired take, or the expiry of an area
  set INACTIVE by hand (OA-DSP-136). It is counted once, whether it could not be made, found no room in the
  outbox or was lost at the flush, by the one function that writes it, so a caller cannot give it back as a
  success. A row with no room for every notice draws the line without its next step. It is not tried again, since
  on the chain it would stand after records that came later. It never ends the session. A frame of a session that
  lost none is the bytes it always was.
  - **Not the count of the chain's gap marker (OA-AUDIT-004).** The two answer different questions and can
    differ either way. The marker counts every write the chain did not take since it last took one. So it also
    counts the record of an entry that was refused for want of it, which the controller was told, and each try at
    the record of the end of an alert or of a point-out, which has a line of its own. The strip counts from the start
    of the session to its end, over as many gaps as there were, and also a record that could not be made, which the
    chain never saw. The marker is written when the chain takes a record again, or at the close: until then the
    strip alone says that records are missing.
- **OA-AUDIT-019** The entry chain says what the session itself did, in records of action 13 (`SessionChange`,
  role `operate` or `configure`), told apart by their target.
  - **`SESSION START`** is the first record of the chain. It says what the session was started on: the digest of
    the issued package's manifest, or a bare snapshot or the synthetic model, with the digest of the adaptation
    and of the input; training on or off; the terrain warning off, on synthetic data or on supplied data; the
    weather, the input log, the idle limit, the hold limits and where the power is read from; the controller
    registry, or that there is none and whether `--no-sign-in` said so; and the digest of each other file and the values of each other
    setting. What was not given is stated as not given. It is written before the entries are deferred, and a
    session that cannot record its start does not start. `run` writes it when it has a chain (`--entry-audit`).
  - **`SESSION END`** is the last record. It says why: `QUIT` or the Esc key, the end of a script or of the
    input, the idle limit, or the error that ended the session. The close settles the entries first and then
    waits for this record, inside the limit it always had (OA-REG-116). When the chain does not take it the close
    says `SESSION END NOT RECORDED` on the terminal and in the journal and goes on.
  - **`TERMINAL AWAY` and `TERMINAL BACK`** say that the console's terminal was left and taken back, and how long
    it was away. The session does not wait for them; one that is lost is counted (OA-AUDIT-018).
  - **`POSITION SELECTED`** says that `ACTOR` made a position the one the console's entries are made from: the position,
    the controller signed in there and the position before it. It is ahead of every entry made under it. The session
    does not wait for it; one that is lost is counted (OA-AUDIT-018).
  - **`ORDER PAST THE RULE`** says that the session was taken on by an operator's order past the rule of two machines (OA-REG-144): the engine gone
    past (`past_engine`), when the order was given (`ordered_unix_s`, from the term) and the wall time of the newest thing the log held then
    (`log_to_wall_ms`): what that engine confirmed after it may be missing. The first engine to serve after the order writes it, before its first
    frame, once, and keeps in its seat's folder that it did; a standby that takes over by the order is that engine. The principal is the console.
    A restart between that record and the mark writes it twice; an engine lost before it was written leaves a chain without it.
  - **Who started it.** The principal of the start is the user of the operating system whose process it is: the
    real user id, with bit 63 set. The details say it as `operating system user 1000`, never as a controller's
    name, with the effective user id when it differs and the login id, which `su` and `sudo` do not change. All
    three are read from `/proc/self`, never from a variable such as `USER`, which anyone can set. What the system
    does not say is stated as not known, the principal is then the console, and the session still starts.
  - **Who did the rest.** The principal is the position set at the console and the details name the controller
    signed in there, who need not have made the change. An end that nobody entered (the idle limit, an error, the
    end of the script or of the input) and a change with no position set have the console itself as principal
    (18446744073709551615), stated as such: no person is made up.
  - **Ended or stopped.** A crash, or a close that was given up before its entries, writes no end. A chain with
    a start and no end behind it is of a session that stopped without closing, or that still runs.
    `oa-audit-verify` prints each of these records after its verdict and says when there is no end.
  - **Size.** The size of a record does not depend on the clock or on how fast the session ran. The log holds the
    clock readings as binary fields of a fixed width, as its other inputs do, and the chain writes them, the time
    away and the count of commands dropped in 20 digits, with zeros in front.
  - **Replay.** Each is an input of the log (kind 59) that holds the text of its record, so a replay writes the
    same chain, byte for byte. The state of the terminal is no input of the engine; its record is logged all the
    same, since without it every record behind it would have another hash. The start is first on the chain and
    not in the log: there it comes after the records that name the rules (OA-REG-077, OA-REG-136). None of them changes a flight, an
    alert or the picture. A log from before them has none, and replays to the chain it had.
  - **A later program's record.** A whole record, its hash right, of an action this program does not know is
    refused by name (its number, and that the program that wrote the chain or a later one reads it), by
    `oa-audit-verify` and by the replay of a stopped log; the watch says the chain cannot be verified, not that
    it is broken. A program from before this requirement refuses the chain as broken at the first record of action 13
    (`InvalidChain`) and cannot name it.
- **OA-AUDIT-020** An entry of the console that comes to no record of its own has one, of action 13 (OA-AUDIT-019)
  on the entry chain, told apart by its target.
  - **`ENTRY REFUSED`** is an entry refused before the engine took it (no flight selected, no `ACTOR`, an `ACTOR`
    with nobody signed in, a claim that is not the signed-in controller, a line that is no entry), or by the engine
    with no role to record it under (a principal that is unknown or may not make it, a time in a sealed window).
    It says what was entered, the position and the controller the entry claimed, the flight selected and the reason.
    The principal is the position set at the console and not the one claimed, which is proved by nothing; with none
    set it is the console itself.
  - **The same refusal again.** A held key can refuse many times a second. The same refusal by the same position,
    one after another, is recorded at the first and at each doubling, each with how many there were, and once more
    when another refusal or the end of the session comes in between.
  - **`TAKE DROPPED`** is a take that waited for its second entry and was dropped: by another take, by a selection
    that had changed, by the next frame, by lost input or by the end of the session. It says the flight and which.
    A take that ran out of time has the record it had (`EXPIRED`).
  - **`PILOT TOLD`** is a word the simulated pilot of a training session was told: the word and the aircraft.
  - **Not recorded.** The refusal of an entry that would only have changed what is shown (a selection, a line, a
    ring, a list, a briefing) or stepped the console, unless its claim was refused. A session with no entry chain
    has nothing to record on, and refuses every controller entry (OA-AUDIT-017). An entry refused at a limit of the
    console is on the refusal record (OA-REG-082).
  - The session waits for none of them; one that is lost is counted (OA-AUDIT-018). Each is an input of the log
    (kind 59), so a replay writes the same chain.
- **OA-AUDIT-021** `AUDIT_ACK` acknowledges `ENTRY NOT AUDITED n` (OA-AUDIT-018). It needs an `ACTOR`, and a controller
  signed in where controllers sign in. It is itself a record of the chain, `LOSS ACKNOWLEDGED`, with the count at
  that time. The line goes from the next frame on, and never the count: at the next loss the line is back with every
  record missing since the session began, and what the close says of the chain (OA-AUDIT-004) does not change. An
  acknowledgement the chain does not take is a loss like any other: the line stays, or comes back when the loss is
  found. With no loss to acknowledge it is refused. It is replayed as it was made.
- **OA-AUDIT-022** A program that makes what a session is started on, or that signs, makes the keys for or takes in
  a bundle, leaves a record of who ran it, in a record of
  action 14 (`OfflineTool`, role `operate` or `configure`). `oa-audit-verify` prints it, as it does a session's.
  - **Who.** The principal is the operating system's user, read as for a start (OA-AUDIT-019), with the effective
    user and the login. That is a user of the machine and no controller, and nobody is checked as allowed.
  - **Where.** On a chain beside what was made: `<clip>.audit`, or the file `oa-adsb-clip --audit` names, which a
    clip written to standard output needs; `import-audit.log` in the directory of an import;
    beside a bundle or a key directory, never in it. A second run on the same
    chain adds to it. A chain that is broken or cut short is left as it is and the program stops.
  - **`CLIP MADE`** has the clip's SHA-256, the parts, the box, the window, the counts, whether the archive was
    whole or where it broke off, and whether `--allow-truncated` was given. A clip, a signature or a key pair
    that then could not be written has a second record, `NOT DONE`, with the number of the first and why.
  - **`SESSION INPUT MADE`** has the SHA-256 of the manifest, of `normalized.tsv` and of the radar recording, which
    is what the start of a session names as its input, whether `--no-adsb` left out the surveillance that is not of
    the radar files, whether the import lost data, and each input. Of an ADS-B input it says what the `.source` beside it says
    of its archive, when that file is of that clip, and otherwise that it is not known.
  - **`BUNDLE SIGNED` and `KEYS MADE`** (`oa-bundle-sign`) have the key id, and the SHA-256 of the manifest and of the
    signature, or of the line of the trust file. They are on `<bundle>.audit` and on `<key directory>.audit`.
  - **`BUNDLE TAKEN`** (`regional-bundle`) is an `import`, and a `verify` or a `replay` with `--allow-build`, that found the
    bundle good: the command, this program's build and the lines of its report, which say what was not checked. A
    check that lets nothing pass and changes nothing has no record.
  - **Before.** The record is on disk before the clip, a file of the import, the signature or a key is written, and before a
    bundle is said to be good. Without it nothing is written and the bundle is refused.
- **OA-AUDIT-023** A live run of `oa-feed` has two records of action 14 (OA-AUDIT-022): `FEED STARTED`, with who
  ran it, the feed, the source, and whether it is recorded, where and under what limits; and `FEED ENDED`, with why.
  They are on the chain `--audit` names, or on `<dir>.audit` beside the recording directory. A run that is killed has no end.
  - **The feed does not wait.** Without a record the feed runs all the same, and standard error says
    `FEED STARTED NOT AUDITED` or `FEED ENDED NOT AUDITED` and why.
  - **A run with no record is a choice.** With neither `--record` nor `--record-raw` nor `--audit` the feed refuses to start,
    unless `--no-audit` is given, which both of those lines then say. Beside any of the three `--no-audit` is refused.
  - **After a crash.** A last record that a crash cut short is moved to a file beside the chain and the chain goes on,
    since whatever starts the feed again has nobody to do it. A chain that is broken is left as it is.
- **OA-AUDIT-024** Each run of the backup's adapter, `oa-dis-adapter` (OA-DIF-041), appends a line at its start and one at its
  end to a plain text file of its own: `--log FILE`, or `<socket>.log`. The start has the time, the process, who the
  operating system says runs it and who logged in, the socket and the source of the stream. The end has the frames served and why.
  - **No chain.** The adapter shares no code with the engine's records, so a fault there cannot take the backup's picture.
    The file has no digest: a changed or missing line does not show.
  - **The picture does not wait.** A line that cannot be written is said on standard error, `START NOT LOGGED` or
    `END NOT LOGGED`, and the frames go on. The end of the program waits for its last line for half a second at most.
- **OA-AUDIT-025** An authorized person approves each new or changed issued adaptation package once, and a live session
  does not start on one that has not been approved.
  - **The approval.** `oa-adapt approve` verifies the package under the digest given, checks that the person named has the
    configure role in the principal registry, and writes `PACKAGE APPROVED` on the chain `<package>.audit` beside the
    package: the SHA-256 of its manifest, which has that of each of its files, the person and the time. A person without
    the role is refused, and `PACKAGE NOT APPROVED` says who asked and why not. Approved again, it is the same approval.
  - **The start.** The console looks for the approval before it opens anything. A start, a restart, a rebuild and a
    standby on an approved digest ask nobody. `SESSION START` (OA-AUDIT-019) says which approval the session runs on.
  - **No approval.** With none, with one of another digest, or with a chain that cannot be read, the start is refused with
    one line: the reason, who may approve, and the command to run. Nothing looks for the approval once a session runs, so none is stopped by it.
  - **A standby** is refused when it starts to follow, never at the switch.
  - **Exempt.** Scripted sessions, `oa-regional-session` runs, replays, training, and sessions on a synthetic model or a
    snapshot. Their start record says that none was asked for.
  - **What it is not.** The approval has no key and is not a signature. It shows who was named, and proves nothing
    against someone who can write the files beside the package.

## Release build (A1)

- **OA-BLD-001** The released binaries are the static musl build, and two builds of one commit
  are identical byte for byte.
  - **Check.** `.github/workflows/repro.yml` builds every product binary and the browser demo in
    release on two runner images, from different checkout paths and home directories, and fails
    unless every SHA-256 matches. It names each differing binary with its ELF sections and first
    differing offsets. It runs on every push to main and weekly.
  - **No build-machine paths.** The released binaries name no checkout directory, cargo home or
    toolchain home of the machine that built them. The same workflow scans every section of them
    and fails on any. Panic locations name source files either relative to the workspace or under the
    fixed `/build/openatca` the build maps the workspace to.
  - **Speed.** Measured 4 Dec on one GitHub runner, 10,000 aircraft for 600 s: the musl build's
    frames took about 6 to 10% longer than the glibc build's, and its peak memory was about 9%
    lower (47.8 MB against 53.0 MB). The glibc build stays a developer build.
