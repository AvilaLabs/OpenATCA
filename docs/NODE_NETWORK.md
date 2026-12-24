# Node network design

This is the target design of the network of facility nodes; SCOPE.md design principle 8 states
the principle, and section 6a sets its security rules. Only the first stage is built: the record,
checkpoints, their comparison and catch-up, run offline on recorded inputs (section 6b). Signing,
links between nodes, peer witnessing and the rest are not. Deterministic replay, which the network
relies on, is ([STATUS.md](STATUS.md)).

## 1. Why a node network

If the whole NAS fits on one laptop (M9), the network between facilities no longer exists to
divide the workload. It can exist for three other things:

- **Resilience.** Every facility can compute the national picture, so a facility can take over a
  neighbour's airspace without first building a picture of it.
- **Independent checking.** Facilities fed the same inputs are to reach the same state bit for bit,
  so a facility whose state differs is found within seconds. Between two architectures this is
  checked today for one recording and no more (section 6b). The committed five-minute ZAU excerpt,
  run from the recording to the checkpoints on an x86-64 GitHub runner (Ubuntu 26.04) and an arm64
  one (Ubuntu 24.04), so under two C library versions, writes the same file on both, byte for byte: for each 5 s window,
  the record size, the record root, the input hash and the state hash, 60 windows of the live lane
  and 59 of the comparison lane. The two files are also compared with a committed digest of the
  file. The check runs on every landing on main and every night. It does not cover another
  recording; flight, route, weather, radar or terrain data (the excerpt is ADS-B surveillance with
  a synthetic adaptation and no terrain warning); a run longer than five minutes; any other C library
  version or CPU of either architecture; or the clock readings each node takes of its own
  clocks, which the program sets to zero. The equality of the maths is by construction and not by
  luck: no crate a node links calls the platform's maths library, whose last bit differs between
  CPUs and C library versions, except three lines, in `oa-adsb`'s summary and in `oa-fixm`'s `track_ddeg`, that no node program
  reaches, and a test fails on a new call. Section 6b lists what else could differ between the two and what was found.
- **Local survival.** A facility cut off from the shared network keeps working on its own sensors.

Control authority is not part of the network. Exactly one position is responsible for each
aircraft, and responsibility moves only by explicit handoff. No vote, quorum or consensus
protocol decides who controls an aircraft or sits in any real-time path.

### What exists today, and what is new

Redundancy and interfacility backup already exist, and the design is measured against them, not
against their absence:

- Each ERAM centre runs two functionally identical channels (FAA, ERAM programme page). The
  separate backup of the Host era, EBUS, was removed after a 2019 safety evaluation and not
  replaced (DOT OIG AV-2020-040).
- FAA Order JO 1900.47G (effective 30 April 2024) requires every facility to keep contingency
  plans that move airspace, frequencies, landlines and surveillance feeds to supporting
  facilities, with control maps and automation adaptations documented well enough that
  technicians can verify the supporting facility is capable. The order does not say the
  adaptations are prepared in advance and loaded.
- After the Chicago Center fire of 26 September 2014, the four neighbouring centres had to modify
  their site-specific ERAM software to take its airspace; the OIG found that ERAM "does not
  automatically enable one Center to control another Center's airspace", and that the lack of
  automatic flight-plan transfer kept some departures waiting 20 to 30 minutes (DOT OIG
  AV-2015-112). We found no public record of an ERAM capability added since then that changes
  this, which is not proof that none exists.

What the design adds is therefore narrow and testable: the automation for any airspace is
already running, verified and current at the supporting facility before it is needed, so a
transfer of responsibility needs no change to the supporting facility's automation; and machine
faults are found by comparing independently computed state.

## 2. What a node is

A node is the OpenATCA engine fed a wider set of inputs. The core does not change. Running
OpenATCA joins nothing by default: a facility turns the node network on with its key. There is one
network, and a node is never asked which (section 6a).

| | Facility node | Observer node |
|---|---|---|
| Who | Authorised facilities, keys issued by the aviation authority | Invited operators who opt in (section 10) |
| Inputs | Surveillance and flight data from their sources, not another facility's output | Public ADS-B only |
| Purpose | Resilience and cross-checking for live operation | A possible later test |
| Effect on any aircraft | Advice to the people in charge | None |

Every node keeps its own record and publishes checkpoints. Nothing else is shared routinely.

### Independent inputs

A facility node takes its inputs from their sources (radar and ADS-B surveillance, flight plans
as filed and amended), never from another facility's automation output. The flight data that
SWIM publishes today (SFDPS) is produced by ERAM at each centre and distributed through each
centre's EDDS/HADDS (FAA, SFDPS page); a node fed by it loses exactly the data it needs when that
centre's automation fails. Research use of SWIM output for comparison is unaffected. Getting
flight data from its source is harder than getting surveillance, and is an open item
(docs/UNKNOWNS.md, UK-007).

### Three kinds of state

| State | What it is | How a node holds it |
|---|---|---|
| Surveillance | Where each aircraft is and how it is moving | Computed from surveillance inputs |
| Flight data | Route, amendments, assigned and interim altitudes, restrictions, coordination | Inputs to the engine: the filed plan plus every amendment and coordination message |
| Control | Instructions issued and acknowledged | Only as far as controllers enter them |

While OpenATCA runs in shadow beside ERAM, controller entries go into ERAM, and a node sees them
only through ERAM's output, so a shadow node's flight-data state is incomplete by construction.
Once OpenATCA is the operational system, every controller entry is an input to the deterministic
engine and is replicated with the rest. An instruction given by voice and never entered is held
by no automation, this one included; the takeover experiment measures how much of the control
state that leaves out.

### The core/shell boundary

The design depends on RULESET section B, which the gate checks mechanically (B7 to B9):

- **Comparison needs a pure core.** Nodes fed the same inputs reach the same state only if the
  core is a pure function of its inputs. A clock read or a randomly seeded hash map in the core
  would make healthy nodes disagree, and every mismatch alarm would be noise.
- **The boundary defines the record and separates the fault classes.** The values the shell
  hands to the core are the inputs a node logs and hashes; the core's state is what it hashes
  and compares. A difference in inputs is a data-path fault in the shell; the same inputs giving
  a different state is a compute fault (section 6).
- **It is what makes the defences against code faults practical.** Inputs entering the core one
  at a time through one boundary let the shell identify and quarantine the input that stops the
  core. Small pure functions are what formal proof, mutation testing and a narrow second
  implementation can cover. The safety monitor is itself a separate core module. A core with no
  operating-system dependence runs unchanged on different compilers, hardware and operating
  systems, which is what platform diversity needs (section 7).
- **It does not catch a wrong requirement.** A pure, proven, replicated core computes a wrong
  specification identically everywhere. Incident replays and review by controllers are the
  defence against that.

## 3. The record

Each node keeps an append-only Merkle tree over every input it consumed and every output it
produced, signed by the node. This is the log structure of Certificate Transparency (RFC 9162):
an inclusion proof shows a given entry is in the log, and a consistency proof shows a later log
extends an earlier one without rewriting it. An investigation can then rely on the record: an
entry cannot be removed or altered without the change being detectable.

An observer node can publish its log as static tiles, as the Tessera log implementation does, so
serving it needs no special server.

Optionally, a daily digest of a facility's log can be anchored in a public timestamping chain
(for example Bitcoin through OpenTimestamps), giving anyone proof that the record existed in that
form on that date.

## 4. Checkpoints

A checkpoint is a signed note in the C2SP format carrying: the node's identity, the log size and
root, the comparison window, a hash of the inputs consumed in the window and a hash of the
resulting state. It is a few hundred bytes. Nodes publish one per region every few seconds.

Checkpoints for a window are compared only after the tracker's late-arrival window has closed.
Reports are ordered by measurement time, not arrival time, so two nodes that received the same
reports in a different order still reach the same state once every report is in.

## 5. Peer witnessing

Every facility node acts as a witness for every other, following the C2SP tlog-witness protocol.
It keeps the last checkpoint it accepted from each peer, demands a consistency proof before
accepting the next, countersigns it, and keeps any refused request as evidence. A node therefore
cannot show one history to one neighbour and a different history to another. With known
membership this needs no outside witness network.

## 6. Comparing, isolating and rebuilding

For offline replay triage, `oa-replay --input-fingerprint` can emit a bounded ordered-input
digest alongside the existing state digest. It hashes validated metadata, replay stream identity,
and payload bytes after the frame and document sealed-window checks. It counts source framing
and gzip refusals, bridge REJECT markers, pipeline errors, and sealed drops separately. The result is partial if the
replay encounters a refusal or a drop, and incomplete if it stops on an error. The recorded
receive and monotonic timestamps are input fields. Compare complete local runs with the same
replay settings and stream grouping. A frame dropped by a document guard may still advance the
replay clock using its accepted receive time, so a partial digest cannot explain every state
difference. Peer authentication and complete delivery require separate evidence.

`--input-fingerprint` and witness modes also report a separate `settings_fingerprint` line. Its
versioned SHA-256 encoding covers every effective `PipelineConfig` and `TableConfig` field and the
ordered logical feed stream kinds and count. Supplying `--verify-settings <settings-sha256>` with
either witness mode checks this precondition before opening a recording. A mismatch withholds
the summary. The same logical streams keep their settings digest when paths, read chunk size
or output controls change. Verify build identity and witness provenance separately.

The opt-in offline `oa-replay --verify-prefix <frames> <input-sha256> <state-sha256>` gate accepts
only when both digests match at the exact admitted-frame boundary. Supply the frame count and
digests from an independently retained, complete `--input-fingerprint` run over the prefix, using
the same exact commit/build, replay settings, feed assignments, and stream grouping. This mode
does not restore state or authenticate the witness; it replays from the beginning, suppresses
checkpoint output, and emits the final summary only if the prefix matches and the observed full
run is complete. It does not establish peer identity, authority, or equivalence under other
settings.

`oa-replay --verify-end <frames> <input-sha256> <state-sha256>` also pins the terminal
boundary. Supply the count and both digests from an independently retained, complete run
of the intended recording under the same settings. A cleanly omitted or appended segment
changes the observed count or input digest and withholds the summary. This flag can run on
its own or with `--verify-prefix` to check both a recovery boundary and the expected tail.
If final verification refuses a partial replay, standard error reports aggregate
`verification_blockers` counters for the applicable input and state checks.

The input hash determines how a disagreement between peer checkpoints is classified.

- **Different inputs:** a data-path fault (loss, delay beyond the window, a feed problem). The
  node fetches what it missed and replays from the last agreed checkpoint.
- **Same inputs, different state:** a compute fault (hardware, memory corruption, a bad install).
  Large fleets show such faults are real: Google's and Meta's published studies of silent data
  corruption found CPUs that compute wrong answers without crashing, some of them consistently,
  so that re-running on the same machine reproduces the wrong answer. Only comparison with a
  different machine catches those.

Isolation follows the same rule as control: the people responsible decide, informed by the
evidence. A node reports a difference at once, and names a member for a compute fault only when
more than half of the members the list has for that window hold the other claim; a member that has
not been heard counts in the list however long it is silent, and no clock enters. With one of four
members down and one wrong, the difference is reported and nobody is named until the member is back
or the list drops it; three against two of five is decided. States are never averaged; for a given
set of inputs exactly one state is correct.

A node is rebuilt from a snapshot. It accepts the snapshot only if the
snapshot's hash matches a peer-countersigned checkpoint at that input position, replays its signed
input log from there, and runs in shadow until it has matched a set number of consecutive
checkpoints before it is trusted again.

### When the faulty machine is the one in use

A machine that keeps disagreeing on the same inputs is a hardware or installation fault, not a
dispute about the airspace: any other machine can replay those inputs and show the correct state.
What follows depends on whose machine it is.

- **Another facility's machine, or an observer's.** Nothing changes for this facility. The owner
  receives the evidence: which machine, since which checkpoint, and which tracks and fields
  differ, from the historical replay comparison package; no current command is claimed.
- **The machine feeding this facility's controllers.** Its picture is in doubt from the first
  failed comparison. Four things happen:
  1. **The controllers see the state, not a diagnosis.** A persistent indication that cannot be
     dismissed while it lasts ("PICTURE UNVERIFIED: PROCESSOR MISMATCH"), under the same rule the
     safety nets follow: a system always says what state it is in (docs/M5_DESIGN.md, rule 1).
  2. **Technicians receive the evidence.** It says how far the states differ, because one wrong
     field in one track and a whole picture diverging call for different urgency.
  3. **The picture moves to a machine that agrees with its peers.** That is the facility's other
     machine, or a neighbouring facility that already computes this airspace. Every facility
     therefore runs at least two machines, on different hardware where it can, so a mismatch
     never leaves it choosing between two pictures alone. The switch is logged, and the
     controllers see it happen.
  4. **With no machine that agrees, the facility steps down the fallback ladder (section 8)**, and
     each step is shown.

  The faulty machine is then rebuilt as above, and it serves no position until it has matched
  its peers for the set number of checkpoints.

Detection comes at the first comparison after the late-arrival window closes, so within seconds.
A machine that computes wrong without crashing is otherwise found only by fleet-wide testing,
which is how Google and Meta found theirs. The test is the fault-injection run in section 11: a
machine made to compute wrong on every cycle, with the time to detect, the time to a verified
picture on screen and the number of wrong frames shown measured.

## 6a. Security

The code is public; the network is not. Who may join is decided by keys, not by secrecy of the
software, as with any well-designed cryptographic system.

### Who may join

- **Membership is a signed list.** The aviation authority issues each facility node a key and
  publishes a membership list signed by several of its own officers, m of n, on offline hardware.
  A node accepts a peer only if the peer's key is on the current list.
- **Adding power is slow; removing it is fast.** A new member or key takes effect only after a
  stated delay, during which any other signer can veto it. A revocation takes effect at once.
- **Keys never leave hardware.** A node's signing key is held in a hardware security module, so
  copying the node's disk does not copy its identity.
- **Links are private and authenticated.** Facility nodes talk only over the operational network,
  never the internet, and every link is mutually authenticated and encrypted with facility keys.
  A machine without a listed key cannot open a connection, whatever software it runs.
- **Observer nodes have no path in.** Any that are run carry the test identifier, on public ADS-B.
  Nothing connects them to a facility node in either direction, so running the same software
  grants them nothing. Their checkpoints are public evidence, never an input to an operational
  node.

### One network

There is one node network, and the software is built for it. A node is never asked which network to
join, and no setting names one. (Design; the node of section 6d is told its few
peers, on one machine.)

- **One identity, in the program.** The network's identifier is a constant that every message and
  every signature carries, not a setting. A message with another identifier is dropped. Rehearsal
  and test use a second constant, shown on screen as a test, whose messages the operational
  network drops the same way.
- **Turning it on is one step.** The facility installs its key and turns the node network on. The
  node reads the membership list, finds the members that compute the airspace it computes, gets
  the record it lacks from them, replays it, and is trusted after its matching checkpoints
  (section 6). Nothing is sent before it is turned on, and a node that has it off says NODE NETWORK
  OFF.
- **The airspace decides who compares with whom.** A node compares with every member that computes
  the same airspace, for each airspace it computes. Nobody sets up, names or picks a group, so
  there is no smaller network to choose by mistake.
- **One membership list, in parts.** Each aviation authority signs the part with its own
  facilities, and every node holds all the parts. A facility near a border finds its neighbours on
  the other side as it finds those on its own. Who is on the list, who admits another country and
  when a place on it ends are for the authorities to decide between them, not for this project.
  The software checks their signatures and applies what they signed; it never adds or removes a
  member by itself. One arrangement it is meant to support: the FAA signs the first list, with the
  facilities of the United States; an authority already on the list signs once for a neighbouring
  country's; and that country then signs for its own facilities.
- **The node is a download of its own.** It is built from this repository and the same engine
  crates, so that its results can be compared, and runs beside whatever system the facility
  controls traffic with, with no OpenATCA console installed. (Not built: the node of section 6d is
  a test program that plays recordings.)
- **One published format.** The messages are specified with test vectors, so a facility that runs
  another system can take part in comparing inputs (which reports each received) from the document
  alone. Such a member runs no engine, so it is never counted when a compute fault is named.
- **An upgrade does not split it.** State is compared only between nodes on the same engine version
  and the same adaptation of the airspace; inputs are compared whatever the version. During an
  upgrade a node runs its comparison lane on the version its neighbours still compare on, until
  they have moved. Without this, every upgrade would divide the network for as long as it lasts.

The code is open, so someone can change the constant and run a network apart. That takes a changed
program; it is not something a facility arrives at through a setting.

### What a node can send, and what a receiving node does with it

A facility node sends its peers two things only: signed checkpoints, and, on request, copies of
inputs it recorded. It never sends a track, an alert, a command or anything a receiving node
displays. Peer data is evidence, never input.

- **A false checkpoint** can do no more than raise a mismatch. It is signed, so its sender is
  known; witnessing (section 5) shows if the sender tells different peers different things; and
  the sender is set aside at once, with the evidence recorded. No node changes its own
  picture because a peer disagrees with it.
- **A false copy of an input** is refused. A node accepts a fetched input only if its hash matches
  the input hash in a checkpoint that at least two peers, agreeing with each other, have signed.
  Otherwise it fetches from the source or from another peer, one at a time.
- **A false snapshot** is refused the same way, and an accepted one serves no position until a
  replay from the node's own record reaches the same state.

### What an attacker who controls a node can do

The worst single case is an attacker who has taken over one facility's node, by a stolen key, an
insider or a software flaw.

- **Other facilities are unaffected.** They compute their own pictures from their own sources and
  take nothing from the compromised node but checkpoints, which they compare.
- **That facility's controllers are told.** A node that shows a false picture produces a state its
  peers do not, so its own controllers see PICTURE UNVERIFIED and the picture moves to an agreeing
  machine (section 6).
- **The record shows what happened.** The node cannot rewrite its log without breaking the
  consistency proofs its peers already hold.

### What remains

| Threat | Why the network alone does not stop it | Defence |
|---|---|---|
| False surveillance at the source (spoofed or jammed ADS-B) | Every node sees the same false input and agrees on it | Surveillance defences: per-source capacity, independence counted by operator and sensor, radar cross-check (DS-09 to DS-11) |
| A stolen key used before it is revoked | The key signs validly | Hardware key storage, immediate revocation, and comparison, which still catches a false state |
| Malicious code in a release | Every node runs it | Reproducible builds signed by independent builders, signed landings, vendored and checked outside code |
| A bug every node shares | Identical nodes agree on it | Section 7 |
| Several facilities compromised together | Agreeing liars can outnumber one honest node | Correctness is decided by replay, not by count: any machine can replay the recorded inputs and show which state is right, and the people responsible decide on that evidence (section 6) |

## 6b. What is built: stage 1

Stage 1 runs offline on recorded inputs. No network, key or signature exists. Requirements OA-NOD-001
to 014 (`docs/requirements/node-network.md`); every statement below is what a test shows.

- **`crates/oa-record`** (split). The core holds the RFC 9162 Merkle tree (bounded to 2^24 leaves,
  the input log's own record bound) with inclusion and consistency proofs and their verifiers; the
  checkpoint body and the signed-note framing of the C2SP text format; the 5 s window, the window
  input hash and the picture hash; and the rules that class two checkpoints, agree one, accept a
  snapshot and count a node in shadow. The shell holds the one signing trait and its operational
  policy. The only signer, `Unsigned`, writes no signature, and operational mode refuses its notes.
  RFC 9162 prints no hash values, so the tree is checked against the RFC's definitions, its listed
  proof shapes for seven leaves and a brute-force recomputation for every size to 64 and every pair
  of sizes. A root does not bind the size (a proof for three leaves also verifies as the first
  leaves of a four-leaf tree with that root), so a checkpoint carries its size.
- **`tools/oa-node-check`** (shell). A node runs the existing engine on the inputs it is given,
  keeps its record (the leaf is the hash of an input's kind and body as the input log writes it) and
  emits a checkpoint for a window when the first cutoff of a later window arrives. The tests run two
  and three nodes on the committed five-minute ZAU excerpt, through the session's own path to its
  input log: identical checkpoints; a corrupted engine state classed as a compute fault; a node that
  missed an input classed as a data-path fault, which takes the window's inputs from a peer only if
  their hash and the record's root match the agreed checkpoint, and replays to agreement; and a node
  started from a snapshot that matches the others' checkpoints, is trusted at the twelfth match, and
  is refused when the snapshot's hashes do not match.
- **Naming.** `majority_checkpoint` decides the claim of a window that more than half of the list
  holds, the members not heard counting in the list, and returns `Decided(index)`, `Split`,
  `Disagree` or `Same`. It differs from `agreed_checkpoint`, which two peers suffice for: that one
  chooses a record to rebuild from, and a naming is a charge. The tests run every assignment of
  right, wrong, other wrong and not heard for up to seven members, in every order of arrival.
- **Agreement.** `agreed_checkpoint` counts peers by origin (one origin listed twice is one peer, and an
  origin that gives two different claims for a window counts for neither) and returns `Agreed(index)`,
  `Split` or `None`. A claim is agreed when at least two origins hold it. When two different claims each
  reach two, the answer is `Split` whatever the order of the set, a three-to-two division is a split as
  well, and no node rebuilds from either side: count does not decide, replay does (section 6). The tests
  run every order of a two-to-two split. The TLA+ model has three nodes, which cannot split (two claims
  of two holders need four), and checks that at most one claim is agreed at a time.
- **Snapshots.** The engine has no serialised state, so a snapshot is an in-memory copy of the
  runtime with the record's leaf hashes. Its picture hash is the hash the donor had when the window
  closed, not one computed from the copy; a copy with the right hashes and a wrong engine is found
  by replay, not by the hash check. A log with audit-chain or peer-session records is not covered:
  the copy does not carry them.
- **The model.** `docs/tla/NodeRecord.tla` is checked with TLC 2026.12.16 (TLA+ tools 1.8.0): three
  nodes, six inputs, windows of two, one fault at a time; no error in 56,493 distinct states.
  The two weakened variants (a fetched window accepted without its hash; a rebuilt node serving
  without its shadow matches) each fail with a counterexample. `tools/check_node_model.sh` runs
  them, on GitHub (`node-model.yml`, TLA+ tools 1.7.4) when a model changes. The bounds are small and the model abstracts hashes and time. Liveness is not checked.
- **The same recording on two architectures.** `oa-node-checkpoints` (`tools/oa-node-check`) converts the
  committed excerpt, runs the session over it to its input log, has one node with its comparison lane consume
  the log, and writes every checkpoint as text (`tests/golden/excerpt.checkpoints`, 123 lines, 18.9 kB): the
  record size, record root, input hash and state hash of each window, 60 of the live lane and 59 of the
  comparison lane, and nothing of the machine (no time, host, path or origin). The after-land workflow
  (`node-checkpoints`, two minutes on each runner when first run) builds and runs it from the same commit on
  `ubuntu-26.04` (x86-64) and `ubuntu-24.04-arm` (arm64), each from the recording and not from the other's
  log, and on each a second time with the portable SHA-256 rounds, because the first run uses the SHA
  extensions where the CPU has them and the arm64 CPU has none. `check_node_checkpoints.py` fails unless the
  files are the same bytes and the committed digest, and names the first window of each lane that differs and
  every value of its line that differs: a different size, root or input hash means the machines were given
  other inputs, a different state hash alone means the same inputs and another state from the engine. A
  failure of this job is a defect on main. Tests flip one bit of one value of each of the five columns of the
  committed file, in a live line and a comparison line, and require that the comparison name that lane,
  window and value (`tests/checkpoints.rs`, `test_check_node_checkpoints.py`). The Rust test of the same file
  runs in the landing gate and, on arm64, in the after-land `arm` job against the committed file.
- **What is set aside.** The session stamps each cutoff with the wall and monotonic clock of the machine that
  ran it, and the live lane's leaf for the cutoff includes the stamp, so two runs of the session over the same
  recording on one machine give different live roots and input hashes (the state hashes are equal). The program
  sets the stamps to zero before the node consumes the log. The session also writes a record when its log falls
  behind the disk by more than two seconds and one when it has caught up (OA-REG-078). A recording is gone through
  as fast as the machine goes, so one slow sync makes them, and each is a record more in the live lane. The
  program leaves them out. Between real nodes the live lane's input hashes differ in both, a counted difference of
  inputs and not an alarm (section 6c). The comparison lane takes only the reports of a cutoff and holds neither. The excerpt has ADS-B
  surveillance only: no radar, flight, route or weather input, a synthetic adaptation, no terrain warning, no
  controller entry, no host record. Those paths are not run by this check.
- **What could differ between the two machines.** Every crate a node links (90, none from outside the
  repository) was searched. Platform maths: 31 lines called it. Two, in `identity_book::distance_m`, a great-circle
  distance compared against thresholds, were reached by the excerpt; the other 29 (the terrain provider, the
  coast route, the QNH conversion, the MVA queries, one replay converter) were reached by none of its inputs.
  All now call `oa-math`, and `tests/platform_maths.rs` fails on a new call, leaving three lines that no node program calls.
  No `mul_add`, and Rust does not fuse a multiply and an add on its own. A float cast to an integer saturates
  on both. `usize` is 64 bits and the byte order little on both, so neither can differ between these two
  machines. A hash map's iteration order can differ between them even with a fixed hasher, since its table
  probes 16 slots at a time with SSE2 and 8 with NEON; no iteration order of a hash map reaches an output in
  the code read. The SHA-256 rounds are chosen at run time, the SHA extensions on x86-64 and the portable
  rounds on arm64, and give the same digests (the crate's own tests and the second run above). A NaN that
  arithmetic makes has a different sign on the two architectures, so the state digest writes every NaN as one
  value (`input_log_state.rs`).
- **The regional engine in the simulator** (OA-NOD-033 to 036). `oa-node-sim --engine real` runs the seeded plans of
  section 11 with the live `Node` and the comparison `Lane` as each node's engine, on the committed excerpt's cutoffs
  (`src/sim/real.rs`). The codecs are the input log's own; a node that computes wrong adopts a report with its altitude
  changed after the leaves and the input hash are made; a bit flip in memory applies a measurement no source made to
  both lanes without a record. The engine takes a cutoff only at a whole second of receipt time and later than the
  last, so the scenario stamps a cutoff with the whole second of the node's clock and the refusals of every node are
  counted and printed by `run`. The plans of tests/real_sim.rs (no fault, one node computing wrong, a bit flipped in
  an engine, a member dead the whole run, a cut-off longer than memory, a crash and restart, a member that signs two
  summaries, a flood) each assert what the nodes name, void and say; two run in every pull request and the rest in the
  after-land workflow, which also runs the toy seeds in four shards and the real-engine seeds for about twenty
  minutes, and checks one pinned trace hash on x86-64 and arm64. A snapshot of the comparison lane is a copy of the
  engine (`regional_checkpoint_clone`). Running it here found that the copy left out the place each data block had in
  the last frame, so the next picture drawn from a copy could place some blocks elsewhere and have another hash, and
  a node that went back was then named for a compute fault it did not have. The copy holds the places now, and a lane
  replaced by its copy before every window has the checkpoints of one that never was (`tests/real.rs`).
- **Not built.** Signatures and the validated gateway; links between machines (section 6d has nodes linked on
  one) and the witness protocol (section 5); the persistent record and its tiles; the PICTURE UNVERIFIED indication and
  the switch of a picture (section 6); observer nodes; the simulation of section 11 with links, signatures or the
  regional lane under hostile reports (the regional engine itself runs in the simulator, above). The windows
  close on receipt cutoffs of the recorded log; the late-arrival handling belongs to the session
  shell that builds each cutoff's batch.

## 6c. Two lanes

Each node runs two lanes. The live lane computes the controller's picture from that node's own sources only; peer
data never enters it. The comparison lane computes state over the reconciled input set of a closed window. A report is
placed in a window by its measurement time, by a rule every node applies the same way, and is named by a leaf hash that
leaves out the node's own receipt times. When a window has waited out `LATE_NS` (5 s, set from a measurement below) at every node, the nodes exchange the window's input hash and the list of leaf hashes. A
report a node lacks is fetched and accepted only by hash. Only then is the comparison engine stepped, once, over the
set in a fixed order, and the state hash checkpointed.

So a timing difference, a report inside the window at one node and outside at another, becomes a fetch and a counted
event, never an alarm. An alarm is raised only for the same reconciled input hash and a different state hash, which is
a compute fault. Built in `tools/oa-node-check/src/lane.rs`, modelled in `docs/tla/NodeLanes.tla` (property
`NoFalseAlarm`; the variant that compares before reconciling gives a false alarm). On the 300 s excerpt the second lane
took about 1.5 to 2.5 s more than the 4.6 to 4.8 s of the live lane and about 33 to 40 MB more resident memory.
Reports that carry route text are not reconciled yet and are counted.

Cost of a lane, measured for the simulator (release build, the 300 s excerpt, one laptop core, with a measuring
program that is not kept, taken at 60, 180 and 300 s into the excerpt). A node with both lanes held about 86 MB at 60 s. A copy of the comparison
lane (`Lane::snapshot`: a deep copy of the runtime, the record and the picture) took 7.6, 8.1 and 8.0 ms for the first
and 5.9, 2.4 and 2.6 ms once the allocator was warm, and added 18.5, 17.1 and 17.7 MB resident each (nearly the same
at each time: the runtime's tables are sized by capacity). One window adopted by the comparison lane took 16.2, 17.3
and 17.8 ms (mean 16.3 ms over 59 windows, 0.96 s in all; the first 7.4 ms), and the live lane 47 to 50 ms for a window of
five cutoffs (about 10 ms a cutoff, 2.78 s for the 300 cutoffs; 12.9 ms the first window). So a copy for every one of
64 windows would be about 1.2 GB for one node: a node keeps the snapshots spaced (OA-NOD-035), and the simulator keeps 8
windows of memory for the regional engine (`REAL_KEEP_WINDOWS`). Going back over a window costs its adoption (17.8 ms)
and a copy for it (2.5 to 8 ms), 26 ms at most, and the replay rate of the lane in the simulator is 8 windows a tick,
a fifth of a second of the one a tick is.

Old windows in pieces. Before this step a node that went back further than its memory read its whole log into memory
and held it for 60 ticks (on the regional engine 1.88 to 2.37 MB, 10.6 to 13.8 ms in one call), and a revision
replayed every window in one call (15 windows took 275 to 326 ms, about 20 ms a window, so 64 would take about 1.3 s
in one call, by extrapolation). Now a revision of more than the replay rate replays in slices on a second lane while
the first goes on, one exchange at the end puts it in place (OA-NOD-023), the log is read by ranges of blocks of 64
windows from an index (OA-NOD-037), and behind its memory a node keeps one snapshot for each doubling of the age
(OA-NOD-038): for a day of 17,280 windows 30 copies at 17.7 MB, about 531 MB (arithmetic from the count). The
regional engine's replay of a block was not measured again after the change; the second-lane equality with it is a test
(`tests/real.rs`). What a node holds of its log at once is held by check (p) and a promptness of 4 s by check (o).
A session reads the blocks wanted most first (proofs owed, its own search, the peers' claims, their questions), at
most four at a time, a block giving way to another after 6 ticks, so a proof for a window behind the blocks held
does not wait for the next session. A search asks for headers a block at a time, so the peer reads one block for
each ask. A replay just begun begins again for an older window, so the proofs of a burst cost one replay.

A disk that never answers. After a start a node sends nothing until the disk says that what it read is durable
(OA-NOD-017). If the disk never says so, the node stays silent for good and says nothing of why, not even to whoever
runs it: no notice is published, and its peers see a member that is not heard.

Old claims and records by block digests. A node that hears a peer again after longer than its memory used to compare
nothing of the time between: the claims of those windows had left memory, and a search covered at most 1,024 windows
in 256 asks. Now a node keeps two 32-byte digests of each block of its log that has left memory, one of the inputs of
its windows and one of the claims it logged of them (64 bytes a block, 17,280 bytes for a day of 270 blocks; 896 bytes
at each node after 14 blocks in the long run), and audits with each peer what left its memory not compared with
it, one peer at a time (OA-NOD-040 to 047, 059). It asks for the digests of at most 270 blocks, then for the heads of the claims of each block whose claims
differ, one block an ask, and for the whole claim where one member has two of a window with equal or crossing covers:
the two are the proof, the node says the member equivocated and passes nothing on. For blocks whose inputs differ it
hands the windows to the search at its scan step with no limit, asks them all, and replays once. A peer answers digests
from memory and heads by a read of its log, one block a read, paid from the asker's answered-bytes bucket. The
equivocation of the L11 plan (seed 7000302) is said 24 s after the two can talk and nobody said it before; check (q)
holds every run to a bound and the planted bug `no-audit` fails it. The cut-off of 736 windows with the lie to the
end of the run, which failed check (n) before, ends with one record. Not covered, and said in L11 of
`docs/requirements/node-network.md`: a cut-off that lasts to the end of the run or longer than the seven days of digests a node keeps (1,890 blocks, 120,960 bytes), and a claim a node did not log (its
bucket was empty).

Healthy nodes that did not settle. A few seeds of the sweeps ended with healthy nodes apart. One was for good: a node
gave its own summary in the ask of its tick before the sync, a crash took the summary, and the one it made after made it
void at every other node (OA-NOD-017). Others took minutes: two honest nodes read their logs in turn, each while the
other waited out a read that had brought nothing, and now each says how long it waits so that they read together
(`LogWait`, OA-NOD-023). Check (r) goes on with any run of the usual length (250 s) that ends with healthy nodes apart
in any window, to 500 s, and fails if they still are in a window of the first 220 s. So it finds a difference that
stays. It does not find one that is slow to heal: the sweep prints the seed of every run that healed between 250 s
and 500 s and the time it did, and checks (i), (m) and (n) hold the nodes to their bounds, in the run gone on with when a
bound ends after 250 s. A difference in a window after 220 s, or in a run made longer than usual, is asked by those three
only.

Reports ahead of a node's clock. The engine refuses a whole cutoff that holds one report measured after the time the
cutoff is stamped with, or that is not later than the last. A node whose clock is a tenth of a second behind would
then lose its whole live picture while its comparison lane agreed with everyone. So what feeds a node keeps such a
report back until the first cutoff at or after its measurement, and leaves out and counts only one that is more than
a window (5 s) ahead, which is a fault of the clock to be told. The simulator's feed does this (`RealEngine::admit`),
and `run` prints how often a report waited and how many were left out. The path from a live feed to the engine is not
built; it must do the same.

One check bound was the toy's, and the regional engine has its own: the ceiling of a healthy node's log (j) is the
toy's 6.2 times its quiet log with five members (1,000,000 bytes against 160,510) and for the regional engine six
times its own, a quiet log being the cutoffs as the engine encodes them, each report again in the record of its window
and 32 bytes of it in the summary of each member (8,546,453 bytes with four members, 2,310,360 of them the feed). The
other bounds are in virtual time and in windows, and the engine enters them through its replay rate (8 a tick, checks
(k) and (n)) and its memory (`keep`), so none is the toy's; none was widened to pass a seed.

`LATE_NS` measurement. `oa-lateness` (`tools/oa-node-check`) reads a recording through the session's own reader and
takes, for every report, receipt time minus measurement time, per source kind. Data: the unsealed ADS-B recording
`derived/nas-hour-20261119/conus-2050-2200.oaf`, 19 Nov 2026 21:00 to 22:00 UTC (one full hour), 4,425,128
surveillance reports. Result: mean 490 ms, median 490 ms, 90th percentile 890 ms, 99th, 99.9th and 99.99th
percentiles 990 ms, maximum 990 ms, minimum 0, none later than 5 s. The spread is the archive's one-second snapshot.
`LATE_NS` is 5 s, five times the observed maximum. Flight, route, weather and adaptation have no recorded data under
`derived`, so they are not measured, and an archive carries no live network delay; the figure is to be remeasured on
the first live feed. A test counts the reports later than `LATE_NS` on the committed excerpt.

## 6d. The node as a program

`oa-node run FILE` (`tools/oa-node`, OA-NOD-061 to 069) runs the state machine and the regional engine of section 6b
outside the simulator, on the committed excerpt, with a real disk, a real clock and links to its peers. It is a test program. Its
traffic is a recording and nothing is signed, and each line of its standard output says so.

- **One thread owns the state machine** and gives it one event at a time: a finished sync, the timer, a cutoff of the
  recording, then one message of the next peer. Other threads have the disk and the links, so the step waits for
  neither.
- **A link is a Unix socket** for each pair, on one machine, with a hello and then the messages of the state machine.
  The network is off unless the settings say on, and then only the peers they name are linked. A peer that is slow, hangs,
  floods or sends what is no message costs its own queue and its own connection, and what other nodes pass on of it has
  at most half of their links and goes after their own words (OA-NOD-067).
- **A node that is killed goes on from its log.** It reads the log back, makes its checkpoints again and says how many
  are the same bytes. The cutoffs of the time it was down stay missed, and it is not trusted until its checkpoints have
  matched those of two peers that agree (section 6). With two members that never comes: a real network has three or more.
- **A full, failing or hanging disk** stops what the node writes out: no checkpoint is written out that is
  not on the disk (OA-NOD-063).
- **A node that joins late** (`start = join`) has no log. It takes the record from its peers, replays it from the first
  window and counts after 12 matches (OA-NOD-069).
- **Not built.** Links between machines; signatures, whose place is held by marks that
  prove nothing about who made them; and **a start from a saved state at a checkpoint**. `start = checkpoint` keeps that
  place and is refused. A node's record begins at the first window and a start replays all of its log, so a start takes
  longer as the log grows, and a log over 1 GiB (about seven hours of the excerpt's traffic with four members) is refused.

## 7. What replication does not catch

Identical deterministic nodes agree on a shared bug, and they fail together on a shared poison
input. The UK's NATS lost its flight server in 2014 on a latent limit (151 where 193 was needed)
present in both its primary and its backup; Ariane 501's two inertial reference units ran the same
software and failed the same way. Agreement between nodes proves the software ran correctly, not
that it is correct, and not that its inputs were true.

Independently written versions of a program are not a cure. Knight and Leveson's 1986 experiment
rejected the hypothesis that separately written versions fail independently, and later
replications, including a 2026 study using AI coding agents in several languages, found the
same. Voting between versions still reduces failures on average, but by an amount that varies
and that cannot be multiplied out into a probability.

Code faults are therefore met with diversity, in this order of evidence:

1. **An independent safety monitor on every node.** A small, separately written checker bounds
   every output track against the raw measurements, physical limits, update ages and table
   limits. This is the Simplex runtime-assurance pattern: a simple, heavily verified component
   supervising a complex one. It shares no code with the tracker and is verified far more
   thoroughly.
2. **A raw-surveillance path** to the display that does not pass through the tracker.
3. **Platform diversity:** different compilers, hardware and operating systems across nodes, and
   staggered restarts, so a time-dependent fault (such as a counter that overflows after a fixed
   uptime) cannot strike every node at once.
4. **A second implementation of narrow, well-specified pieces only** (for example the safety
   nets), used as a differential-testing oracle, never counted as an independent vote.
5. **Version diversity during upgrades:** some nodes stay on the previous release, so a new
   release that behaves differently is caught by comparison.

Two further rules:

- **Poison input.** An input that crashes or stalls processing is quarantined and the node runs
  on without it. It is never reprocessed on restart, and it becomes a permanent test.
- **Limits at their maximum.** Every configured limit is tested at its maximum and one past it,
  and uptime is tested past every counter width, as a standing check. NATS 2014 passed full
  decision coverage; no test used the configured maximum.

## 8. Fallback ladder

1. Full picture.
2. Picture annotated by the safety monitor.
3. Raw surveillance only (the role the Host-era EBUS backup played for en route before its removal,
   and STARS's emergency service level plays for terminal).

Every step down is logged and counted.

On a host on battery, or one whose live frames are late, the node sheds its comparison lane and peer link before any
work of the session (rank NODE): it runs standalone on its live lane, sends nothing and answers nobody, and when mains
returns it adopts the windows it skipped at the replay rate and publishes their checkpoints. Peers see a silent member.
The design, and what is not done, are in `docs/design/POWER_SHED.md`, part 2.

The offline `oa-scope-replay --raw-only` command requires a receipt basis. With
`--raw-receipt recorded`, it uses the OAF receipt timestamp. With
`--raw-receipt archive-reconstructed`, it uses the latest decoded observation time in the
archive frame as the availability proxy for the whole batch. The report names the basis and
counts observations still waiting for receipt separately from future-dated observations that
have already arrived. Recorded mode refuses a clip whose receipt clock regresses in stream
order. Equal receipt timestamps are allowed.

Raw replay accepts regular input files and caps reads at 512 MiB, history at 65,536 rows, and
rendering work at 32 million history visits. The sealed path and time checks apply in both modes.
Each address can contribute its newest fresh observation as of the rendered frame. A row with
the ADS-B stale flag (no position in the 20 s before it) is current and is drawn; it is counted as
following a gap. Observations at the same time that differ in position are counted and withheld;
a difference in the stale flag alone is not a conflict. A caller using
the lower-level columns API supplies its own receipt and source-quality checks. The offline
drill draws observed positions with a finite age cutoff. Its raw-only picture says
`NO FRESH RAW POSITIONS` when that frame has no unique latest age-fresh valid
position; a valid off-map position and a valid position rejected only by target capacity still
count as evidence. This picture cue is not a feed-outage classification.

## 9. Time

Comparison windows need clocks that agree. Each node takes authenticated network time (NTS,
RFC 8915) from several independent sources, carries it through outages on a local oscillator, and
checks its clock against the times in its peers' checkpoints. A disagreement raises an alarm; it
never moves the clock. Where trustworthy time comes from
when GNSS is jammed or spoofed is open (docs/UNKNOWNS.md, UK-005); NTS does not stop delay
attacks.

## 10. Observer nodes: a possible later test

An observer node is the same node program fed public ADS-B only, from an aggregator such as
adsb.lol or from its operator's own receiver. It is not a feature of the network and nothing is
built for it now. Its use would be a test: several nodes in different places, on different
hardware, with inputs that really differ and links that really fail. Whether to run one is decided
once nodes talk over real links (section 11), and it would start with a few invited operators.

The public evidence that the software computes what it claims does not need it: the check of
section 6b (one committed recording, the program, and the expected file) can be run by anyone.

Where one is run, an observer node never connects to an operational system, never carries an
authority's feeds, applies the LADD block to anything it displays or publishes, and says on screen
that it is not for navigation or air traffic control. It joins or publishes nothing until its
operator turns that on.

## 11. Testing plan

- **Deterministic simulation of the shell.** (Built for the protocol with a toy engine, `tests/sim.rs`, and for the
  regional engine on the committed excerpt, `tests/real_sim.rs` and `oa-node-sim --engine real`; section 6b.) The unmodified engine runs under a simulated network,
  disk and clock driven by a seed, with injected message loss, delay, partitions, clock skew,
  torn writes, bit flips, a node that sends different checkpoints to different peers, and a
  node whose processor computes wrong on every cycle (section 6). The
  comparison itself is the state checker, and every failure replays from its seed. This is the
  method of FoundationDB's simulator and TigerBeetle's VOPR.
  Plans that failed are known (OA-NOD-059): A, with no loss of power, is cured, and B, with battery and late
  frames, is open. What passed below is those seeds on the build of that day.
  With the regional engine (`oa-node-sim run <first> <count> --engine real --recording <path>`) the recording is read
  once and shared by every node and seed. On 20 December 2026 seeds 22,000,000 to 22,000,239 passed every check: 240
  networks, 383,787 cutoffs given to the live lanes (46 refused, none of them in a comparison lane), 44,941 windows
  adopted by the comparison lanes, and all 200 wrong checkpoints that had to be named were. The same code passed
  89,600 networks with the toy engine, 25,600 of them on seeds not used before (23,000,000 to 23,025,599). The same
  sweeps of the versions before it failed on three seeds, and each is now a test (18006091, 21016754, 21001316 in
  `tests/sim.rs`). On 20 December 2026, with the replay in slices and the log read by blocks, seeds 24,000,000 to
  24,025,599 with the toy engine (four processes of 6,400): 25,597 passed and three failed; the first run of the
  check (p) failed seven more, which was the check's bound of the records of a replay that never ended and is fixed.
  Traced, the three were faults of the node in the new step, and fresh sweeps after each round of fixes found eight
  more (OA-NOD-039 lists all eleven and the two that were the checks'). Then seeds 26,000,000 to 26,025,599 and
  27,000,000 to 27,025,599 with the toy engine passed every check, and 48 seeds from 27,000,000 with the regional
  engine, in runs of six. With the audit by block digests (OA-NOD-040 to 047), seeds 28,000,000 to 28,025,599 with
  the toy engine passed every check (four processes of 6,400), and so did 48 seeds from 28,000,000 with the regional
  engine; an earlier build of it failed two of those toy seeds (28,012,215 and 28,015,118), traced to a search that
  an audit covered without the audit being on, and fixed.
- **Protocol model.** The log, checkpoint comparison, recovery and catch-up are modelled in TLA+
  (`docs/tla/NodeRecord.tla`) with weakened variants that must fail; the first stage's model is
  checked (section 6b). The sink cutover and retry protocols have no model yet; earlier bounded models
  were removed with commit 8f1a66a.
- **Proofs.** Kani proofs on the Merkle, signature-envelope and parsing code, as for the rest of
  the project (docs/VERIFICATION.md).
- **Monitor mutation study.** Bugs are planted in the tracker and the share the safety monitor
  catches is measured; the bugs it misses are reported as prominently as the ones it catches.
- **Unannounced takeover experiment (the headline test).** A facility's node is cut off without
  warning in a replay of real traffic. A neighbouring node must continue the affected airspace
  with its current surveillance and flight-data state and no change to its configuration.
  Measured: time to a working picture, flight-data state missing or wrong at takeover, entries a
  controller would have to re-make, and checks failed. Compared against the three architectures
  in section 12a, not only against 2014.
- **Incident replays.** Each real incident in docs/LEGACY_SHORTCOMINGS.md and the migration
  record is replayed or assessed: did the node setup prevent it, reduce it, or make no difference,
  and why. Among them: the Chicago Center fire (September 2014), the Los Angeles Center ERAM
  outage (April 2014), the NATS failures of 2014 and 2023, the loss of the remote radar feed for
  Philadelphia's Newark sectors (2025), and the 13 November 2026 network flood.

## 12. What may be claimed, and how it is measured

| Claim | Measured by | Against |
|---|---|---|
| Faulty machines are detected | Detection rate and time to detect under injected hardware faults | A single node with no peers |
| Code faults that identical nodes share are caught | The monitor mutation study: share caught and share missed | Replication without a monitor |
| A facility can take over a neighbour's airspace with no automation change | The unannounced takeover experiment | A prepared regional standby, and the current contingency procedure (JO 1900.47G) |
| Poison inputs do not stop the system | Every recorded crashing input replayed; time to quarantine | Restart-and-reprocess |
| False alarms are rare | Mismatches raised on fault-free replays and live shadow | Zero |

No availability figure or failure probability is derived from the number of nodes.

## 12a. Architectures compared

National replication at every facility is a hypothesis, adopted only if it beats the cheaper
options on these measurements:

| Architecture | What it is |
|---|---|
| Facility-specific | Today's pattern: each facility runs its own airspace; contingency plans move airspace to supporting facilities |
| Regional standby | Each facility also runs, continuously and verified, the airspace of the neighbours it would support |
| National | Every facility runs the whole NAS |

Compared on: the takeover experiment; failure scenarios a single neighbour cannot cover (two
adjacent facilities lost, a supporting facility itself degraded); fault identification, where
naming which node is wrong needs at least three nodes computing the same airspace and a regional
pair can only report that they disagree; and cost in distribution bandwidth, compute, the number
of sites holding national data (a security exposure), and configuration management.

## 12b. Storage by role

Processing is deterministic, so a node stores its inputs and the hashes of its outputs; outputs
are regenerated by replay. The checkpoint chain is kept permanently and is a few megabytes a
year. Raw inputs are kept for the retention period and then pruned, except windows tied to an
incident.

| Role | Storage needed (estimates) |
|---|---|
| Facility node | The retention period of national input; at about 10 GB a day, 45 days is under 0.5 TB |
| Archive (one or two nationally, if the authority wants long-term history) | A few TB a year uncompressed |
| Observer, regional | A rolling day of its own area or less: a few GB |
| Observer, national | A rolling day: about 5 to 10 GB |
| Developer or researcher | The recordings they choose: one national day is about 5 to 8 GB |

The national ADS-B figure is measured (1.32 GB for the four peak hours of 17 November 2026,
about 80 bytes a report); the radar share is estimated until radar is recorded. Unpruned, a node keeping
every national day would grow by 5 to 8 GB a day; nothing in the design requires keeping
everything at every node.

## 13. Deliberately left out

- Consensus by vote or by computational work, and any blockchain. Membership is known and
  authenticated, so classical fault tolerance applies; proof-of-work exists for open membership.
- Byzantine agreement protocols (PBFT and its successors). Nodes compare results; they do not need
  to agree on a single input order. A crash-fault protocol is a held option only if a single
  agreed input order across facilities is ever required.
- Any new dependency in the core. Node features live in the shell, each added only when a
  milestone needs it.

## 14. Limits and open questions

- A transient fault that heals before the next checkpoint is missed; output comparison at a finer
  grain may be needed.
- Published fault-rate studies come from server fleets and define their rates differently; no
  probability of undetected corruption is quoted from them.
- Moving national inputs to every facility must respect the traffic-contract rule (SCOPE
  principle 5); multicast distribution, not one copy per site.
- Taking over airspace also needs radio frequencies, radar feeds routed to the new site, and
  controllers trained on that airspace. The node design removes the automation and adaptation
  part of that problem only.
- Whether checkpoints for non-public data may be published at all is a policy and export
  question; facility checkpoints stay within the operational network unless the authority says
  otherwise.

## Sources

- RFC 9162, Certificate Transparency version 2.0; C2SP signed-note and tlog-witness
  specifications; Tessera (transparency-dev).
- RFC 8915, Network Time Security for NTP.
- Bitcoin Core, assumeutxo design document.
- J. Zhou et al., "FoundationDB: A Distributed Unbundled Transactional Key Value Store", SIGMOD
  2021; TigerBeetle, VOPR simulator and TigerStyle documentation.
- P. Hochschild et al., "Cores that don't count", HotOS 2021; H. Dixit et al. (Meta), "Silent Data
  Corruptions at Scale".
- J. Knight and N. Leveson, "An experimental evaluation of the assumption of independence in
  multiversion programming", IEEE Transactions on Software Engineering, 1986.
- L. Sha, "Using simplicity to control complexity", IEEE Software, 2001 (the Simplex architecture).
- UK CAA, NATS System Failure 12 December 2014, independent enquiry final report, May 2015; UK CAA,
  independent review of the 28 August 2023 flight plan processing failure (CAP2993).
- DOT Office of Inspector General audit reports on ERAM, including AV-2012-179 and AV-2020-040;
  AV-2015-112, "FAA's Contingency Plans and Security Protocols Were Insufficient at Chicago Air
  Traffic Control Facilities", 29 September 2015.
- FAA Order JO 1900.47G, Air Traffic Control Operational Readiness and Contingency Planning,
  effective 30 April 2024.
- FAA, En Route Automation Modernization (ERAM) and SWIM Flight Data Publication Service (SFDPS)
  programme pages.
