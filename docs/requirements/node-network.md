# Node network

## The record, checkpoints and comparison (crates/oa-record, tools/oa-node-check)

Stage 1 of the node network (docs/NODE_NETWORK.md sections 3 to 6). It runs offline on recorded inputs: no
network, no key and no signature exists yet, and nothing here is shown to a controller.

- **OA-NOD-001** The record's tree is the append-only Merkle tree of RFC 9162 section 2.1: the leaf hash is SHA-256
  of 0x00 and the data, the node hash SHA-256 of 0x01 and the two children, the root of the empty tree SHA-256 of
  the empty string, and the left subtree of an n-leaf tree holds the largest power of two below n leaves. Inclusion
  and consistency proofs are made by the algorithms of sections 2.1.3.1 and 2.1.4.1 and checked by those of
  2.1.3.2 and 2.1.4.2. RFC 9162 prints no hash values; the tests check the hashes of the empty tree and the empty
  leaf (SHA-256 of nothing and of one zero byte), the shapes of the proofs the RFC lists for seven leaves, and a
  brute-force recomputation written apart from the tree for every size from 1 to 64 (root, every inclusion proof)
  and every pair of sizes (every consistency proof), with a changed leaf, index, root, path or proof refused. The
  size is not bound by the root alone (a three-leaf proof also verifies as the first leaves of a four-leaf tree
  with the same root), so a checkpoint carries its size beside the root. A consistency proof from an empty tree is
  refused, as the RFC defines none. Tests: `tests/merkle.rs` of `oa-record`.
- **OA-NOD-002** The record is bounded. A tree is made with a capacity of at most `MAX_LEAVES` (2^24, the input
  log's own record bound), reserved at once; an append is at most 24 hashes and no allocation, and an append at
  capacity is refused with `Full` and changes nothing. A proof holds at most `MAX_PROOF_HASHES` (25) hashes inline;
  an index or size past the tree is refused. A node keeps at most `MAX_CHECKPOINTS` (32,768) checkpoints and
  `SNAPSHOTS_KEPT` (2) snapshots. Work for a proof or an earlier root is linear in the size asked for. Tests:
  `tests/merkle.rs`.
- **OA-NOD-003** A checkpoint body is the text of the C2SP checkpoint format: the origin line (printable ASCII, at
  most 96 bytes), the tree size in plain decimal, the root hash in base64, then three extension lines in this
  order: `window <number> <first> <end>`, `inputs <hash>` and `state <hash>`. Text of any other shape (a leading
  zero or sign, a missing or extra line, a hash that is not 32 bytes, an origin with a space, a window that ends
  before it starts) is refused; base64 is canonical padded base64 and anything else is refused. Tests:
  `tests/note.rs`.
- **OA-NOD-004** A note is the checkpoint text, a blank line and zero or more signature lines of the form
  em dash, space, name, space, base64 of a four-byte key hash and the signature, at most 32 lines and 32 KiB in all.
  A name with a space or a plus, a line without the mark, a missing blank line and more lines than the limit are
  refused. The note framing makes and checks no signature. Tests: `tests/note.rs`.
- **OA-NOD-005** Signing and verifying a note are one narrow trait (`NoteSigner`). The only implementation in this
  stage, `Unsigned`, writes no signature line and verifies none. In operational mode a note with no verified
  signature is refused, including one that carries signature lines the signer cannot verify; rehearsal mode accepts
  it and reports zero verified. No signature or MAC is made by hand: the signer comes from the validated
  cryptographic gateway of stage 2. Tests: `tests/note.rs`.
- **OA-NOD-006** Two checkpoints of one window are classed by the input hash (docs/NODE_NETWORK.md section 6):
  different inputs, record size or record root are a data-path fault, the same inputs with a different picture hash
  a compute fault, different window numbers not comparable. A window is 5 s of receipt time (`WINDOW_NS`), so a
  record one node lacks does not move the next window's boundary; the input hash of a window is a SHA-256 over the
  leaf hashes of its inputs in order, and the picture hash one SHA-256 over the five digests the engine reports for
  a frame (frame, pixels, state, alerts, entry chain). A checkpoint is agreed only when at least two serving peers
  hold the same one (`AGREEING_PEERS`). Peers are counted by origin: one origin listed twice is one peer, and an
  origin that gives two different claims for the window counts for neither. When two different claims each have
  `AGREEING_PEERS` peers (two to two, or three to two) the result is `Split`, not the first in the set, whatever
  the order, and no node rebuilds from either side; with fewer than two peers on any claim it is `None`. Tests:
  `tests/note.rs`.
- **OA-NOD-007** A snapshot is accepted only if its window, record size, record root and picture hash are those of
  an agreed checkpoint, and the leaf hashes it carries make the root it claims. A rebuilt node counts as trusted
  only after `SHADOW_MATCHES` (12) consecutive matching checkpoints, 12 windows of 5 s, the tracker's 60 s drop time;
  any other result starts the count again. Tests: `tests/note.rs`.
- **OA-NOD-008** Two nodes, each running the existing deterministic engine on the same recorded inputs (the
  committed five-minute ZAU excerpt, run through the session's own path to its input log and read back from it)
  and each keeping its own record, emit 60 checkpoints that are identical in every field but the origin, with
  picture hashes that differ from window to window and agree between the nodes. An input is shown to be in the
  record by an inclusion proof, and a later checkpoint to extend an earlier one by a consistency proof, both
  checked against the other node's checkpoint roots. Tests: `tests/network.rs` of `oa-node-check`.
- **OA-NOD-009** The same inputs with a corrupted engine state on one node (an input applied to the engine and not
  to its record) leave that node's record equal to its peers' and are classed as a compute fault from the first
  comparison after the corruption on, never as a data-path fault, and two agreeing peers outvote the odd one. Tests:
  `tests/network.rs`.
- **OA-NOD-010** A node that never received one input is classed as a data-path fault at the window of the
  loss. It rebuilds from its snapshot of the last agreed window, takes the window's inputs from a peer only if their
  window input hash and the root of the record with them are the agreed checkpoint's, replays them, and emits the
  agreed checkpoint and every later one. A copy with a swapped input, one input short or one input extra is refused
  and changes nothing. Tests: `tests/network.rs`.
- **OA-NOD-011** A third node starts from a snapshot taken at an agreed checkpoint, replays the log from there and
  emits the same checkpoints as the first two; it is trusted at the twelfth match and not before. A snapshot with a
  wrong picture hash, root, size or window is refused, and so is one whose leaf hashes do not make its root. A
  snapshot whose hashes are right and whose engine is an earlier one passes the hash check, because the engine has no
  hash of its own, and its node is found by replay: it never matches and is never trusted. Tests: `tests/network.rs`.
- **OA-NOD-012** Each node runs two lanes. The live lane computes the controller's picture from the node's own
  sources only; peer data never enters it. The comparison lane places each report in a window by its measurement
  time, never its arrival, identified by a leaf hash that leaves out the node's receipt times. When a window has
  waited out `LATE_NS` at every node, the nodes exchange the window's input hash and leaf hashes; a report a node lacks
  is fetched and accepted only if it hashes to its leaf (a mismatch refuses the whole offer and changes nothing; a
  report outside the window is refused). Only then is the comparison engine stepped once, over the set in a fixed order
  with a receipt time of the window's end, and the state checkpointed. Two nodes whose reports straddle the boundary in
  opposite ways reach the same checkpoint with zero alarms and a counted fetch. Tests: `tests/lanes.rs`.
- **OA-NOD-013** An alarm is raised only for the same reconciled input hash and a different state hash. A node
  whose engine was corrupted without a record is named alone, in every window after, with nothing fetched. A
  difference of inputs is counted, not alarmed. TLA+: `NodeLanes.tla`, property `NoFalseAlarm`; the weakened variant
  that compares before reconciling gives a false alarm. Tests: `tests/lanes.rs`.
- **OA-NOD-014** The comparison lane costs a second engine. On the 300 s ZAU excerpt, in a debug-profile test run
  (optimized with debuginfo), one node took 4.6 to 4.8 s for the live lane alone and 6.4 to 7.3 s with the comparison
  lane, and its peak resident memory rose from about 64 MB to about 97 to 104 MB. Measured and reported, not bounded.
  Tests: `tests/lanes.rs`.
- **OA-NOD-015** The committed five-minute ZAU excerpt, run from the recording to the checkpoints by
  `oa-node-checkpoints` (one node with its comparison lane, the session's clock readings set to zero), writes every
  checkpoint as canonical text: the record size, record root, input hash and state hash of each 5 s window, 60 of the
  live lane and 59 of the comparison lane, in base64 as the checkpoint note has them, and nothing of the machine (no
  time, host, path or origin). The program takes the recording's path as an argument: no program holds the directory it
  was built in, so two builds of one commit stay the same bytes. The file is the committed `tests/golden/excerpt.checkpoints` whichever SHA-256 rounds
  hash (the CPU's or the portable ones), and its SHA-256 is the committed `excerpt.checkpoints.sha256`. The
  after-land workflow runs the program from the same commit on an x86-64 and an arm64 runner, each from the
  recording, and `check_node_checkpoints.py` fails unless the two files are the same bytes and the committed digest;
  where they differ it names the first window of each lane that differs and every value of that line that differs,
  and says that the inputs differ (a different record size, root or input hash) or that the inputs are the same and
  the engine's state differs (the state hash alone). Flipping one bit of one value, in each of the five columns, in a
  live line and a comparison line of the committed file, is named by that lane, window and value; a file that is
  malformed, short or not in order is refused. The excerpt is ADS-B surveillance with a synthetic adaptation: radar,
  flight, route and weather input and the terrain provider are not run, and only one x86-64 runner (Ubuntu 26.04) and one
  arm64 runner (Ubuntu 24.04) are compared. Tests: `tests/checkpoints.rs` and `tests/platform_maths.rs` of `oa-node-check`,
  `.github/scripts/test_check_node_checkpoints.py`.
- **OA-NOD-016** No crate a node links (the normal path dependencies of `oa-node-check`, followed to the end) calls
  the platform's maths library outside test code, except three lines (the summary of the `oa-adsb` command line and
  `oa-fixm`'s `track_ddeg`, which no node program calls), by method (`sin`, `cos`, `atan2`, `exp`, `powf`, `hypot`,
  `mul_add` and the rest) or as `f64::name`; the engine takes them from `oa-math`, whose results are the same bits on
  every IEEE-754 machine. A call added to a crate the node links fails the test until it uses `oa-math` or is listed
  with the reason it reaches no hash. Tests: `tests/platform_maths.rs`.
- **OA-NOD-017** The node's behaviour is a state machine in the library, `Machine`, that takes one event (start, feed
  batch, message from a peer, timer, disk done, revocation) and returns actions (send, write, truncate, sync, set a
  timer, publish a notice), with no thread, clock, file or socket. What a peer relies on (a checkpoint, a frozen
  summary of the reports a node holds for a window) is written to the log and synced before it is sent, so a node
  that restarts never publishes a second, different checkpoint for a window it has sent. A node whose disk does not
  reproduce what its marks say it published, or whose files hold a whole frame that fails its check, says so and goes
  silent without touching the disk, and a torn last write is cut off and is not damage. A restarted node is not
  trusted before twelve matches in a row with the checkpoints its peers agree on. A frame carries a check of its own
  length before the length is believed, so a flipped length is a changed disk and a header cut short is a torn write,
  shown by a flip at every bit of every byte of the last frame. A node is made with a verifier it signs and checks
  with (OA-NOD-026) and refuses a network of more than 64 members (OA-NOD-028). Tests: `tests/machine.rs`.
- **OA-NOD-018** The seeded simulator runs several nodes over a simulated network, disk and clock from one 64-bit seed,
  on one thread, with its own generator, no wall clock and no hash map iteration, so the same seed gives the same
  trace hash on every build; the seed fixes the whole fault plan. Tests: `tests/sim.rs`.
- **OA-NOD-019** A failing seed prints the seed, the one command that replays it, and its fault plan, and the plan is
  reduced by dropping faults while it still fails, so a failure is reproduced from its seed alone. Tests:
  `tests/sim.rs`, `src/bin/oa-node-sim.rs`.
- **OA-NOD-020** For every seed the checker, which knows the plan, requires that:
  (a) no node the plan did not corrupt is named for a compute fault, no member the plan did not make lie is accused
  of equivocation or made void, and no healthy node stops;
  (b) a node corrupted in compute is named by every healthy node it gave a wrong comparison checkpoint, within a
  stated bound after the faults stop, and an even split is reported and decided by nobody (a naming is judged by the
  claims published up to its time: a node that begins to compute wrong later, and replays the window, can make it a
  split afterwards);
  (c) the live checkpoints of each node equal those of a run alone on the same feed, so peer data never reaches the
  live lane;
  (d) no node publishes two different checkpoints for one window or record size;
  (e) a node that sends different checkpoints to different peers is exposed once two healthy receivers can talk;
  (f) a restarted node is not trusted before twelve consecutive matches;
  (g) once faults stop all healthy nodes adopt every window within a stated bound;
  (h) with one member dead for the whole run, and in each side of a partition that holds at least two healthy
  members, comparison goes on within a stated lag past the window's readiness, and a compute fault in that side is
  still named where the naming rule allows;
  (i) once faults stop all healthy nodes hold the same member set and the same comparison checkpoint for every
  window they still hold in memory;
  (j) no healthy node ends with a log of more than `LOG_CEILING` (1,000,000 bytes, about 2.3 times the largest log
  of seeds 0 to 6,399, 432,893 bytes) or holds of one member more than its two buckets let in over the run, each
  its burst and a refill for every tick (OA-NOD-028);
  (k) no node replays more windows in a minute, beside its largest revision there, than the replay rate of its
  engine gives (OA-NOD-023);
  (l) no healthy node reads its log a second time for the same member within 126 s of a read that brought nothing
  (OA-NOD-023);
  (m) while a member floods, the healthy nodes hold the same member set and the same comparison checkpoint of each
  window within `FLOOD_LAG_MS` of its being ready (60 s: the 10 s wait for a summary, the 30 s a claim may be held
  back, and 20 s for the pulls, the revision and the claim round; the longest of seeds 0 to 6,399 is 57.1 s, seed
  3542, a flood with dripped summaries and withheld checkpoints), for the windows ready 5 s or more after the flood
  began and in a run with no loss, delay, partition, crash or slow disk around them, and a node that computes wrong
  is still named where the naming rule allows (OA-NOD-025, OA-NOD-028).

  The plan may make one member lie (OA-NOD-025), for a stretch or the whole run; (h) and (i) are then asked of the
  healthy nodes, which are those the plan does not corrupt, make lie or kill, and a compute fault at a healthy-disk
  node is still named within the stated bound. Checkpoints of different member sets are never compared as one.
  Tests: `tests/sim.rs`.
- **OA-NOD-021** Each of fifteen planted bugs in the machine, behind a switch used only by tests (publishing before the
  sync, trusting after one match, accepting a fetched report without checking its hash, choosing a side in an even
  split, peer data reaching the live lane, not relaying a peer's checkpoint, never naming a node, never revising a
  window for a summary that came late, a revision that drops a member, comparing checkpoints of different member sets
  as if equal, keeping the first of two summaries of a member, taking a relayed summary or checkpoint on the
  relayer's word, asking only the members that listed a report for it, waiting for a member that gives no
  checkpoint, letting a revision follow another at once), is found by the checker within a stated number of seeds (4,
  33, 115, 264 and 80 for the last five, from the plans of those seeds), and the same seeds pass without it.
  Tests: `tests/sim.rs`.
- **OA-NOD-022** One member that is dead or cut off does not stop comparison. A node waits `ABSENT_NS` (10 s) past the
  readiness of a window for each member's summary, then adopts the window with the summaries it holds and says which
  members it compares without; its checkpoint carries a cover: for each window since the first, which members'
  summaries it was built from and which are void (OA-NOD-025), kept as runs of windows that hold the same
  (OA-NOD-031). A summary that comes later for an adopted window is added: the node goes back to the state before the
  first window that changes, adopts the union, replays the windows after it and publishes revised checkpoints
  whose cover is above the one replaced in at least one window and below it in none, each written and synced before it
  is sent. Checkpoints with different covers are never compared for a compute fault; a revision that is not above
  what it replaces, or two bodies from one member for one cover, is equivocation. What a window holds of a member only
  goes up (nothing, one summary, void), so nodes that can talk end at the same value for each member in any order of
  messages. Trust counts windows, not revisions, and a revision that disagrees resets it. Tests:
  `tests/machine.rs`, `tests/sim.rs`.
- **OA-NOD-023** A node goes back at most once a tick. After a revision that replayed `k` windows the next waits `k`
  over `Engine::REPLAY_WINDOWS_PER_TICK` ticks (8 for the lane, 2 for the toy, whose memory is shorter), rounded up.
  What came meanwhile goes into that one revision and nothing is lost, so a member that releases summaries one at a
  time costs a node at most that many windows of replay a tick on average (a 64-window revision, about 8 s of the
  next). Check (k) holds the windows a node replays in any minute, less the largest revision in it, under that rate
  times 60 and a tenth for the clocks. The planted bug `no-replay-budget` lets a revision follow another at once and
  is found by it (seed 80); the fault `DripSummaries` is the lie.

  From memory a node goes back at most `KEEP_WINDOWS` windows (snapshots of the comparison lane, in memory). Further
  back, when a peer's claim shows members it lacks in a window older than that, or a peer asks about one, it reads
  its own log, at most once in `DEEP_TICKS` plus `DEEP_COOLDOWN` ticks. It keeps what the log holds (summaries,
  proofs that a member is void, adopted sets) for `DEEP_TICKS` ticks, asks for the summaries and reports it lacks
  and the proofs it lacks, goes back to the start of the lane and adopts every window again by the same rule, so
  both sides of a long partition end at the same union.

  A member whose claims or questions made a node read for nothing waits twice as long each time before it can cause
  another read: 80 ticks, then 160, up to `DEEP_BACKOFF_MAX` (3,600 ticks, one hour). A read that was followed,
  within the `DEEP_TICKS` the log is kept, by the node going back to the start of the lane (which only what the
  read brought makes it do) forgives the members it was for, so an honest member after a real partition heals at
  the same speed as before. A member's wait is forgotten once `DEEP_BACKOFF_MAX` ticks have passed since it ended,
  so an honest member that is down for a stretch seven times, hours apart, is waited for at the first speed each
  time. A liar that asks whenever it is allowed gets 29 reads of a node in a day (reads at 0, 140, 360, 740,
  1,440, 2,780 and 5,400 ticks, then 3,660 apart). Check (l) and the fault `InflatedCover` are the lie and the
  check.

  A summary no one backs with reports holds no revision back after `ABSENT_NS`. A gap longer than the log is not
  bridged by this: that node is rebuilt from a peer's snapshot. Snapshots are in-memory copies and a restart replays
  the node's own log. Tests: `tests/machine.rs`, `tests/sim.rs`.
- **OA-NOD-024** The growing member set is modelled in TLA+ (`docs/tla/NodeSets.tla`): no false alarm, a revision is
  above what it replaces, a node publishes at most one checkpoint for a set, and every node ends with the same
  value for every member once the summaries have arrived. Each weakened variant (comparing different sets, a
  shrinking revision, publishing again for one set, never revising) fails, and the model is not vacuous. With a
  member that may send two different summaries (the last, from some nodes one and from others another), what a node
  holds for a member is none, one summary or void, a value that only goes up and joins in any order; the nodes that
  follow the rules end with the same value for every member, nothing but that member is ever void
  (`HonestNeverVoid`), a void member is reachable, and the variants without the void rule (the first summary wins)
  and without the exchange of what nodes hold end with different values for ever (a deadlock of TLC). Run by
  `tools/check_node_model.sh`.
- **OA-NOD-025** What a member contributes to a window is a value that only goes up: nothing, one summary, void. Two
  different summaries signed by one member for one window, or a signed summary that lists a report proved to belong
  to another window (OA-NOD-027), make that member void for that window: its reports are left out of the window.
  The proof is logged, synced and passed on to every peer once, answered to any peer that sends the member's summary
  of the window, and published as a notice naming the member. A proof of two summaries holds the two signed headers
  (OA-NOD-026), at most 144 bytes (`proof_bytes_max`) whatever the summaries' sizes; a proof of a report of another
  window holds the summary and the report. The join does not depend on the order, and an honest node never signs two
  summaries (its summary is synced before it is sent). Claims with equal covers and different inputs start an
  exchange of every summary of the windows up to theirs, for 40 s, so the contradiction is found.

  A cover carries a present mask and a void mask for each window, and claims are ordered by that value, not by the
  number of members. A claim that contradicts one a node holds is recorded as equivocation and published whether or
  not the set of that member's claims is full: the claim takes the place of one that is no part of the proof. Once
  the set holds a pair that contradicts, no further claim of that member for the window is taken, so the evidence
  is the pair and a claim that was evicted cannot come back and swap again.

  Added to the simulator are eight lies of one member, for a stretch or for the whole run, in every seed's plan:
  two summaries; a forged summary and checkpoint in another member's name; a report of another window; a report
  given to some peers only; a checkpoint withheld; a flood (far windows, too many leaves, many checkpoints, and for
  eight windows a second a valid summary of half to all of `Engine::MAX_ITEMS` reports, the same to every peer or,
  in half the windows, one report longer to the peers of odd number, in a different order of peers for each
  window); a cover that says a member is void in the first window with no proof; and summaries kept back and
  released one a second.

  What one lying member can still do, each with its number (the lane at its cap of 32,768 reports a window,
  OA-NOD-028; a day is 86,400 ticks and 17,280 windows):
  (L1) take its own contribution out of the windows it lies about (void, once for each window);
  (L2) delay the naming of a compute fault by `WITHHOLD_TICKS` (30 s) for each revision, by giving no claim;
  (L3) make a node wait `ABSENT_NS` (10 s) for its summary of each window;
  (L4) make a node go back and adopt windows again, at most twice for each window of its own (its summary, then its
  void), each revision paid for by the wait of OA-NOD-023: a node replays at most `REPLAY_WINDOWS_PER_TICK` windows a
  tick on average, and one revision more than that in any minute;
  (L5) make a node write to its log, in a day at most: 18,137,623,296 bytes of summaries of it (a bucket of 16
  summaries of 1,048,656 bytes, 16,778,496, and a refill of 209,732 a tick for 86,400 ticks); 18,137,623,296 bytes
  of proofs against it if each is a summary and a report of another window, which is one a window at most because
  it is void for the window after, or 2,488,320 bytes if each is two headers (17,280 of at most 144 bytes); and 177
  million bytes of checkpoints (a bucket of 128 KB and a refill of 2 KB a tick);
  (L6) make a node hold in memory of it at once at most 71,308,608 bytes of summaries (one for each of the 68
  windows from the oldest kept to 4 ahead of the one adopted) and as much of proofs, which is what check (j) holds
  the toy to (68 times 2,128 bytes, twice);
  (L7) make a node read its whole log, once at the first claim or question of its that wants a window older than
  memory, and again only after 140 ticks, 220, 380, 700 and so on, doubling up to an hour: 29 reads in a day
  (OA-NOD-023);
  (L8) be named in a notice, for a void, for running out of its budget (once for each stretch of the lie), or as the
  holder of a claim that contradicts another of its own;
  (L9) make nodes hold different member sets of windows already adopted, for a while: it can sign a valid first
  summary for each of the windows a node keeps (64) and give them in a burst, and each node keeps the 16 that
  reach it first and the rest at one a window period, so for up to (64 - 16) * 5 = 240 ticks two nodes may hold
  different member sets of those old windows and compare nothing of them; the windows that come after are not
  affected, for a summary more than `SUMMARY_AHEAD_WINDOWS` (4) ahead of the node's window is not kept (derived,
  not measured: the simulator's flood is of the windows ahead, which check (m) covers).

  What it cannot do, each with the check or test that shows it: make an honest member void or accused (check (a),
  6,400 seeds); put its words in another member's mouth (OA-NOD-026, `tests/machine.rs` and the forged relay of
  `tests/sim.rs`); keep honest nodes apart on the set of a window ready after its flood began, or stop comparison or
  naming there (check (m), `a_member_that_floods_valid_summaries_does_not_keep_honest_nodes_apart`,
  `a_flood_of_valid_summaries_in_a_run_that_keeps_forty_windows_does_not_keep_nodes_apart`); make a node keep or
  write more than L5 and L6 (check (j)); make a node read its log or replay its windows at a rate it does not pay
  for (checks (l) and (k)); or make an honest node stop (check (a)). Two members that lie together are not
  covered (two claims with two holders each remain a split that nobody decides, and it is reported). Tests:
  `tests/machine.rs`, `tests/sim.rs`.
- **OA-NOD-026** Summaries and checkpoints carry a tag of the member they are of, and the machine is given an `Auth`
  that signs for it and verifies (member, bytes, tag); a summary or checkpoint whose tag does not verify for the member
  it names is dropped and counted, whoever sent it (relayed or direct). The tag of the simulator is made by an
  authority that knows what each node really signed; it stands in for a signature, and no cryptography is written
  here: the real key arrives with the signing of stage 2. Until then a tag proves a member said it only inside the
  simulator. What a member signs for a summary is a header: a domain string, the window, the number of leaves and
  the hash of the sorted leaf list (`InputHasher`: SHA-256 over a domain string and the 32-byte leaf hashes in order,
  with the count bound in, so a different list gives a different hash unless SHA-256 collides; it is neither a sum nor
  an XOR). The signature therefore covers the list as much as one over all of it would, and a proof that a member
  signed two summaries of a window is two headers (OA-NOD-025). A node signs once: each of its own summaries when it
  freezes it (the tag is kept with the summary in the
  log) and each version of its own checkpoint when it first wants to publish it (the tag is kept with its mark and in
  memory), and nothing is signed again when it sends it again, answers a pull, replays its log or restarts. Stage 2
  signs with a TPM, where one signature can take a large part of a second, so the signatures a node makes are one for
  each window of its own and one for each revision, and no more. Tests: `tests/machine.rs`, `tests/sim.rs`.
- **OA-NOD-027** The engine decides whether a report belongs to a window (`Engine::verify` takes the window; the toy
  refuses a report of another window as the regional lane does with `WrongWindow`), so a refusal by the lane is only
  ever the node's own fault: a node lists only reports of the window, and a report of another window listed by a
  member's signed summary is the proof that makes that member void. Tests: `tests/machine.rs`, `tests/sim.rs`.
- **OA-NOD-028** What a peer can make a node hold is bounded. These are dropped and counted: a summary or claim for a
  window outside the first window and two memories (`KEEP_WINDOWS`) past the one to adopt; a summary of more
  reports than a window can hold (`Engine::MAX_ITEMS`, 32,768 for the lane, 64 for the toy); a cover that does not
  have a cell for every window up to its own, or names members that do not exist; a claim of a member for a window
  that is not the member's; and, once two of them contradict, any further claim of one member for one window (more
  than `MAX_CLAIMS` (4) different claims, which are kept only while none contradicts another). A summary for a
  window more than `SUMMARY_AHEAD_WINDOWS` (4) ahead of the one a node is on is not kept and not charged: an honest
  member signs a window when it is ready, and the node asks again when it comes to the window.

  A member can make the node log checkpoints at most as fast as a bucket of 128 KB filled 2 KB each tick
  (`CLAIM_BUCKET_BYTES`, `CLAIM_REFILL_BYTES`); beyond it a larger checkpoint is compared from memory and not logged
  or passed on.

  Summaries of a member, and proofs against it, are charged to two buckets of its own. Each fills by one summary of
  `Engine::MAX_ITEMS` reports (32 bytes a report and 80 more) each window period (5 ticks), so the refill is always
  what a member can validly sign for a new window, and holds `BUDGET_BURST_SUMMARIES` (16) of them, which limits
  bursts only: a member that was cut off for a quarter of the windows a node keeps (16 of 64) and had its largest
  windows then still gets them all at once. A summary or proof that does not fit is not kept now and is asked for
  again (the pulls ask every tick), so an honest member that catches up is delayed and never refused. The node
  publishes a notice naming the member once for each stretch of refusals (`Notice::Budget`, within
  `BUDGET_EPISODE_TICKS` of the last), and counts them. A compile-time assertion for each engine requires that the
  largest summary and the largest proof (two headers, or a summary and a report) each fit a bucket that is empty to
  full.

  For the lane at its cap of 32,768 reports a window (`MAX_EVENTS_PER_WINDOW`, `1 << 15`): a summary of at most
  1,048,656 bytes, a refill of 209,732 bytes a tick, a bucket of 16,778,496 bytes. The most a liar can make a node
  write in a day (86,400 ticks) is the bucket and a refill for each tick: 16,778,496 + 209,732 * 86,400 =
  18,137,623,296 bytes of its summaries, and as much of proofs against it if each is a summary and a report (two
  headers are 17,280 proofs of at most 144 bytes, 2,488,320 bytes). The committed ZAU excerpt has 60 windows of
  27,255 reports, the largest 497 reports (a test in `tests/lanes.rs`), so the cap is 66 times the largest window
  of the excerpt; the hour measured by `oa-lateness` for the whole of the US has 4,425,128 reports, 6,146 a window
  on average (its largest window is not measured), so the cap is 5.3 times the average of the country. For the toy
  (`MAX_ITEMS` 64, honest windows of at most 15 reports): a summary of 2,128 bytes, 426 a tick, a bucket of 34,048.
  `MAX_EVENTS_PER_WINDOW` and `Engine::MAX_ITEMS` are the one place that changes all of this.

  A window an honest node holds above the cap is counted and left out in the order the reports arrive, so two
  nodes may hold different reports of it; each lists at most the cap, so no summary is refused, and each adopts the
  union of what they list, which may be above the cap (`Lane::adopt` and the toy's `adopt` take the whole set
  they are given). Nobody is named, voided or stopped for it
  (`a_window_larger_than_the_cap_at_honest_nodes_names_voids_and_stops_nobody`).

  A network of more than 64 members is refused (`Machine::new`). Check (j) holds the log of a healthy node under a
  fixed ceiling in every run, and the bytes it holds of one member under what that member's two buckets let in over
  the run. Check (m) holds the healthy nodes to one member set and one checkpoint for each window ready while a
  member floods with valid summaries within `FLOOD_LAG_MS`.
  Tests: `tests/machine.rs`, `tests/sim.rs`, `tests/lanes.rs`.
- **OA-NOD-029** A node lacking a report that a summary lists asks, in turn, the members that listed it and every
  peer whose own checkpoint for that window or a later one covers the member that listed it, so a member that gives a
  report to some peers only does not leave the others behind. Tests: `tests/machine.rs`, `tests/sim.rs`.
- **OA-NOD-030** A member that has given no claim for a window `WITHHOLD_TICKS` (30) ticks after the node published its
  own, or whose claim has the same members and other inputs, members neither side holds of the other, or more
  members than the node's (the node may be the one behind), stops counting as a member whose claim could still join,
  so a naming is held back at most that long; a naming held back is published as a disagreement meanwhile. The 30
  ticks count from the first time the node sent its checkpoint of the set it has now, so a revision starts them
  again: the other members revise too, and a naming made before their revised claims come would be made on a part
  of the group (seed 929 named a node in a window where two claims had two holders each, once drip summaries made
  the nodes learn of a void at different times). A restarted node does not send again the claims it sent before, so
  for its windows it waits `RESTART_WAIT_TICKS` (10) from the restart instead (seed 4710 held a naming back for ever
  at a node that crashed while it was held). A member that is void for the window is not waited for: its claim is
  of a set that has it in and stays so (seed 510 held a naming back for ever for it). A genuine split (two claims,
  two holders each) stays a split. Tests: `tests/machine.rs`, `tests/sim.rs`.
- **OA-NOD-031** A cover is kept in memory, sent and logged as runs of windows that hold the same, each a count of 4
  bytes and the two masks of 8 bytes each (20 bytes), so a cover whose outages were all healed is one run: a day of
  17,280 windows is 20 bytes, with a hundred outages open at once at most 201 runs (4,020 bytes) against 138,240
  bytes of a mask a window. The worst case is a cell that differs from its neighbours in every window: 20 bytes a
  window, 345,600 bytes for a day, which only a member that is in and out on every window can make. The relation of two
  covers and the growth rank are computed over runs, equal to the window-by-window result. Tests: `tests/sim.rs`.
