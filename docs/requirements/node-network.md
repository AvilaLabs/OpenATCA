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
  `oa-node-checkpoints` (one node with its comparison lane, the session's clock readings set to zero and its records of a
  log that fell behind the disk left out, OA-REG-078), writes every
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
  that restarts never publishes a second, different checkpoint for a window it has sent. That holds for every way a
  summary leaves the node: the ask it makes of every tick names its own summary, and an answer to an ask for a
  window or for headers does, and none of them gives it before its sync (seed 21,211,889: an ask 173 ms before a crash
  gave one, the crash took it, the node froze another after its restart, and the two were the proof that made an
  honest node void for the window at every other for good). The same holds for what a node reads back at a restart: a
  process that stops and starts again may read what no sync ever covered, so the start asks for a sync and the node
  sends nothing before it is done (one sync a start). A node whose disk does not
  reproduce what its marks say it published, or whose files hold a whole frame that fails its check, says so and goes
  silent without touching the disk, and a torn last write is cut off and is not damage. A restarted node is not
  trusted before twelve matches in a row with the checkpoints its peers agree on. A frame carries a check of its own
  length before the length is believed, so a flipped length is a changed disk and a header cut short is a torn write,
  shown by a flip at every bit of every byte of the last frame. A node is made with a verifier it signs and checks
  with (OA-NOD-026) and refuses a network of more than 64 members (OA-NOD-028). Tests: `tests/machine.rs`.
- **OA-NOD-018** The seeded simulator runs several nodes over a simulated network, disk and clock from one 64-bit seed,
  on one thread, with its own generator, no wall clock and no hash map iteration, so the same seed gives the same
  trace hash on every build; the seed fixes the whole fault plan. `ReadLog` promises no order, so in half of the seeds
  each read of a log takes a time of its own (1 to 40 ms) and one overtakes another; in the others the reads are done
  in the order they were asked for, 20 ms each. Tests: `tests/sim.rs`.
- **OA-NOD-019** A failing seed prints the seed, the one command that replays it, and its fault plan, and the plan is
  reduced by dropping faults while it still fails, so a failure is reproduced from its seed alone. Tests:
  `tests/sim.rs`, `src/bin/oa-node-sim.rs`.
- **OA-NOD-020** For every seed the checker, which knows the plan, requires that:
  (a) no node the plan did not corrupt is named for a compute fault, no member the plan did not make lie is accused
  of equivocation or made void, no healthy node says of a healthy peer that its record is not what its summaries
  make (`Notice::Record`, OA-NOD-032), and no healthy node stops;
  (b) a naming is right if the claim it was made against had more than half of the list among the claims published
  up to its time (a node that begins to compute wrong later, and replays the window, can make it a split afterwards;
  a node that stops within the slack after it names, for a time or for good, counts for the claim the others hold,
  since its own was not sent yet (seed 23,112,566); a node that names its own claim, which may stop or sync too late to reach the record, is judged by the claims the
  others held, and so is one that revises the window within the slack after it names, whose claim is replaced before
  it is sent: seed 26,006,951 named at its adoption with three of four holding the claim and revised 17 ms later, as
  it does on main);
  a node corrupted in compute that gave a healthy node a wrong comparison checkpoint is named by that node within a
  stated bound after the faults stop when more than half of the list, counting the claims that reached the node while
  the window was in its memory, hold the claim it differs from, and otherwise the node has said a split or a
  disagreement of the window. A window counts for a healthy node only if its own final comparison checkpoint of it
  held the same inputs, size and root as the wrong claim, because a node whose claim is not among those of the window
  has nothing to name from (OA-NOD-030). A healthy node that so held two claims of the same inputs with two members behind
  each, and neither with more than half, has said a split of that window, unless it named a member in it (a claim passed on by
  another gave it the majority: seed 30,000,992). A member that had given it two claims of the window that contradict is
  not counted from then on, since the node holds the proof and leaves it out too (OA-NOD-030). So it is with the
  naming: a node is to name the member when it held the wrong claim, its own, and enough others against it at one time
  before the second claim came, and one that had both claims before it adopted the window says that the member gave
  two (seed 50,806,833). What others published and it did not have
  in time is not counted (seed 27,400,564: two wrong claims alike, and the second right one from a node cut off
  until the window had left memory). Which claims a node counts, and from when until when, is one rule for the split, the
  wrong claim and those it differs from (`sim/check/counts.rs`): a claim that reached the node while the window
  was in its memory and at most twice `keep_windows` and `DEEP_MARGIN` ahead of the window it adopts next (the
  node refuses a later one, `window_ceiling`), and that no crash took off its disk before the sync; a failure says the time
  the node counted it. A claim of a window older than memory is not published again after a
  revision, so a node's last claim of such a window may keep other inputs than the others' though the sets end equal
  (check (n)); (b) takes the claim as it was. The run summary prints how many namings (b) demanded;
  (c) the live checkpoints of each node equal those of a run alone on the same feed, so peer data never reaches the
  live lane;
  (d) no node publishes two different checkpoints for one window or record size;
  (e) a node that sends different checkpoints to different peers is exposed when two healthy receivers can talk for
  10 s while both have the window in memory; the run summary prints how many never met in time, which check (q) holds to
  the audit of OA-NOD-040 to 046 (OA-NOD-025, L11);
  (f) a restarted node is not trusted before twelve consecutive matches (the run that trusted it is the one counted,
  not the windows it adopted after), and is trusted by the end if the time it has for that was over when the feed
  ended: `TRUST_MS` (80 s: twelve windows of 5 s, and 20 s) after the restart, or, when battery or late frames hold
  its comparison lane before that, `TRUST_MS` after it has adopted the last window that was ready before they ended
  (check (s) bounds that adoption, OA-NOD-054, and the bound stands in for one never made). A match needs a window
  that the node and two peers hold, and a peer holds its last `keep` windows: the windows skipped match nothing, the
  count begins again behind them, and the node is then where one that has just restarted is. With battery from 40 to
  100 s and late frames from 103 to 170 s that adoption is after 170 s and the node is due after 250 s, when the feed
  has ended (220 s): 9 of 29 seeds failed the check for that alone. A node held to the end of the run is not asked.
  One whose read of its log in a disturbance brought
  nothing, so that the next, `REREAD_MS` later, leaves too little of the run for twelve matches, is counted and not
  failed; a match counts by the checkpoint the node held when it counted it, sent or not (seed 19,806,642
  crashed 4 ms after its twelfth match, before the sync that lets the twelfth checkpoint be sent; in seed 23,303,639 a
  window left memory before the sync of its revised checkpoint was done);
  (g) once faults stop all healthy nodes adopt every window within a stated bound;
  (h) with one member dead for the whole run, and in each side of a partition that holds at least two healthy
  members, comparison goes on within a stated lag past the window's readiness, and a compute fault in that side is
  still named where the naming rule allows;
  (i) once faults stop all healthy nodes hold the same member set and the same comparison checkpoint for every
  window they all still hold in memory (a node that adopted one window more has dropped one more). Two causes give the
  nodes more time, both for windows that have left memory and are in the logs only. A liar may give a value of such a
  window near the end of the run: the time counts from its first arrival at any of them, in a form a node may take, as
  in (m); or, when it came to that node within `DEEP_MARGIN` (2) windows of the window leaving its memory, where a
  summary is neither kept nor read for (OA-NOD-023), from when the node first holds a summary of the member for the
  window, since it cannot take the value before it is given again (seed 967 with battery and late frames at the
  liar: its summary of window 10 came 40 ms after the window left memory and was held only after 170 s, when the
  liar's frames were in time and its claims showed the window). A value that came
  when the log is read for it, or that the node never held after, counts from its arrival. And a node may read its log while it cannot talk with another healthy node at any time of the read, which
  costs it a wait before the next (OA-NOD-023): the time counts from the end of that wait. A read that brings nothing
  with the links up gives no time. From then the nodes have `settle_ms`: a session that has just begun and the wait
  after it (80 ticks), the 10 s they wait for the reports, two replays of all the windows there are, three ticks and
  1 s for the clocks (140 s at 220 s in the toy). When that time is not over at the end of the run (and, for the first
  cause, every window apart is one of those), the check asks at the end of it, in the run gone on with, for the same
  sets in every window and one checkpoint of a later window that all of them published the same. While such a wait is
  still to settle check (n) asks nothing, and (i) asks then for the windows that left memory too; in a run longer than
  the usual 250 s, which is not gone on with, none asks for those. The check decides from the logs
  whether to give that time, and judges the checkpoints the nodes published. A checkpoint is sent after its sync, so a node whose log holds the value
  and whose checkpoint still waits for the sync is given the time too: a window that was apart a tick before the end
  counts as apart. The run summary prints how many were asked so, and how
  many could not be because such values went on coming to 500 s;
  (j) no healthy node ends with a log of more than `LOG_CEILING` (1,000,000 bytes, about 2.3 times the largest log
  of seeds 0 to 6,399, 432,893 bytes; 435,253 bytes over seeds 0 to 12,799) or holds of one member more than its
  two buckets let in over the run, each its burst and a refill for every tick (OA-NOD-028);
  (k) no node adopts again more windows in any one tick than the replay rate of its engine gives, counted for each
  life of each node (OA-NOD-023);
  (l) no healthy node reads its log a second time for the same member within 126 s of a read that brought nothing:
  from when the node asked for its blocks until it was over the node did not go back to a window older than memory
  (OA-NOD-023). Counted from when the last block was in, the check blamed a node that had gone back 1 or 2 ms before, for
  what the first blocks brought (seeds 30,501,884 and 31,306,605);
  (m) while a member floods, the healthy nodes hold the same member set and the same comparison checkpoint of each
  window within `flood_lag_ms` of the later of two times: the window being ready, and the last time a value of
  the liar for it or any window before it (a summary, or a header or summary inside a proof) first reached a
  healthy node in a form a node may take: a summary of more reports than a window holds is refused by every node, and its
  value counts from the first header or proof with it (seed 31,358,051, where that came 175 s later).
  The world records what was really delivered, and only the first arrival of a value counts: a
  copy handed on again, by anyone, does not move the start, and the two summaries of a liar that gives one to
  some peers and another to the others are two values, the start being the later of their first arrivals. A
  window before it is counted because the checkpoint of a window covers every window before it. What the liar
  releases late is its own doing, so a bound counted from the window being ready would fail a liar that
  releases a little later with nothing wrong in the machine. The windows held to it are those ready 5 s or more
  after the flood began, in a run with no loss, delay, partition, crash or slow disk around them. The checkpoint of a
  window covers every window before it, so a window apart at the end of its bound has its own bound after the time of
  the older ones when an older one, on which a disturbance fell, was still apart at the start of it: the bound of
  check (n) after the last disturbance before it (60 s and the replay of the windows there were). So has one that
  was ready before a wait of a healthy node as in (i) was over, after the time (i) gives for that wait. By then
  every window up to it is the same in the logs, every healthy node has published its checkpoint of the window, and
  the claims are the same, or the check fails (seeds 20,802,067 and 21,900,924 held a window
  with no fault near it to 17 s while a window of a cut-off before it was settled inside its own bound). Another
  disturbance in that time moves it past that one by the same bound. When it is past the end of the run, the run is gone
  on with, as for (r), and the check asks there. The run summary prints how many windows were asked at the first time,
  at a moved one and in the run gone on with, and how many were not asked, by reason (the time past 500 s, or a
  window the longer run no longer holds to the bound). At a moved time the sets of the logs are compared for every
  window, whatever its age. The checkpoints are compared only between nodes that still had the window in memory a tick
  after the last change to the record through it, since a node publishes no checkpoint of a window that has left its
  memory: with one such node or none, (m) compares no claim of the window, and a record that differs over equal sets is
  left to (i), (n) and (r). The bound is what the nodes need after the last value: the 10 s (`ABSENT_NS`) they may wait for the reports of a summary
  the liar does not serve, the wait out of the replay of a revision begun just before (the windows kept over
  the engine's replay rate: 3 s for the toy's 6 windows, 20 s for the 40 of a plan that drips), three ticks to
  ask, answer, adopt and publish, and 1 s for the clocks. That is 17 s for the toy, 34 s with the memory of
  40 windows, and the wait of the largest revision a healthy node began inside the bound when that is more than the
  windows kept (a value for a window older than memory has a node go back to a snapshot behind it, OA-NOD-038, and
  the next revision waits out all of those windows; a revision is said when its replay in slices ends, so it counts
  from when it began). A window that two healthy nodes came to the same set of only after it left their memory is
  published by neither again (no peer would take a claim of it): for such a window the check reads their logs, and
  passes when the logs hold the same members and reports in every window from the first to it, adopted and revised
  for the last time by the end of the bound. Naming is no part of it, since the nodes hold one set without
  the claim of a node that gives none; a node that computes wrong is named by the healthy nodes within
  `FLOOD_NAME_LAG_MS` (60 s) of its checkpoint reaching them when more than half of the list hold the other claim
  (OA-NOD-025, OA-NOD-028, OA-NOD-030). The longest time measured over 12,800 seeds is 12,090 ms (seed 3542, the 10 s
  wait and a tick); a plan with a flood, a partition that healed 15 s before the window was ready, and a node that
  went back over the whole lane for a value of a window older than its snapshots, written out in `tests/sim.rs`, took
  17,904 ms, which the bound allows for. Counted from the window
  being ready the longest is 82,073 ms (seed 3542: a flood and dripped summaries released after 101 s).
  (o) while a replay goes on in the second lane a healthy node adopts each window within `PROMPT_MS` (4 s) of when
  it would have without one (the readiness of the window and the wait for absent members; a node that is behind
  takes a window in hand when it comes to it and not when the window is ready: it freezes its own summary of the
  `keep` windows from the one it adopts next, so the wait for a member counts from the adoption of the window `keep`
  before when that is later than the readiness, and it keeps a peer's summary only up to `SUMMARY_AHEAD_WINDOWS`
  past the one it is on (OA-NOD-028), so a summary that came before that counts from when the node first holds it:
  with battery from 40 to 100 s and late frames from 103 to 170 s at seeds 643, 847, 1187, 1332 and 1354 the node
  caught up beside a member that floods, emptied that member's bucket with the windows of the catch-up, and adopted
  4.0 to 9 s after the time the check had taken from an arrival 50 s before the window was ready; the lane adopts in
  order, so every window counts from the adoption of the one before it when that is later, which the check did only
  for a window skipped or held back: at seed 33 a window whose summaries were in at 178.8 s was adopted at 185.8 s
  in the step that adopted the one before it, which had waited for a member; and for a member the plan
  has list reports it does not serve, the whole `ABSENT_NS`, which the node waits with or without a replay: seed
  26,009,631 adopted 6 s after readiness in windows before any replay as in those during one; for a member that ran
  out of its byte budget at the node, the time the node first holds its summary, since those that come before the
  bucket has filled are refused: seed 23,109,341 with the planted bug `one-summary-bucket`; that is so only near a `Budget` notice of the member, not for the
  rest of the run, unless the node goes on refusing it: a member refused for good is not found here but by (m), whose
  healthy nodes then hold different members, as the planted bug `budget-stays-empty` shows beside the other on
  that seed; for a member that lists reports the node lacks, a tick for each full 256 of them (`REQUEST_LEAVES`) from
  the adoption of the window before, as a node asks for the reports of the window it adopts next only and for 256 of a
  member in a tick. So a member that lists reports the others lack delays that window at them by a tick for each 256,
  and by 10 s at most, as one that says nothing);
  a revision of no more
  windows than the replay rate is made at once in the first lane and is no replay going on (seeds 18,500,066,
  18,500,122 and 18,500,157 with the regional engine counted each as one, and a window late for a flood as late for
  it); a window in a disturbance,
  and one at a node that is down or has a slow disk or feed, is left out as in (m). The planted bug `first-lane-waits`
  (the first lane waits for the replay) is found by it;
  (p) no healthy node holds more of its log at once, or reads more of it in a run, than its blocks allow. With `B`
  the most bytes any block of its final log takes and `F` its largest frame: a session holds at most
  `SESSION_BLOCKS` times `B`, a replay at most `REPLAY_BLOCKS` times `B`, and the records of a revision not yet
  exchanged at most `F` for each window it replayed; it reads at most `SESSION_READS * B` (44 blocks, OA-NOD-037)
  for each session it held (and one more), and for each replay `B` for each `keep` windows of it and two more. The log
  read to start is not counted: all of it is in memory until the first pruning. `B` has none of the claims of the
  members, which a node reads for audits only, and those have a bound of their own. An audit goes over the blocks that
  the peer gave digests of and the node has digests of, one after another (`Stage::Claims`), and reads the node's own
  claims of each once at most (OA-NOD-042). A question of a peer for the heads of a block, or for one claim of it, costs
  one read of the claims of that block at most (`start_claim_read`, OA-NOD-044). So the claims read are at most the
  bytes of claims in the final log of the blocks of each answer of digests the node was given, and of the block of
  each such question. No audit reads all the claims of the log unless every block differs. The planted bug
  `whole-log-read` is found by (p);
  (q) a member that gave two healthy nodes different claims of one window, with the same cover, while the nodes could
  not talk until the window had left both memories, is said to have equivocated by a healthy node within
  `audit_bound_ms` of two of them being able to talk for 10 s again (OA-NOD-046). A cut-off that lasts to the end of
  the run, or ends too near it for the bound, asks nothing. The planted bug `no-audit` is found by it;
  (r) no two healthy nodes hold different members or different reports of any window for good. A run that ends with such
  a window, whatever its age, is made again and gone on with to `SETTLE_END_MS` (500 s), and the nodes hold the same
  members and reports in every window of the first 220 s then, and have all published the same checkpoint of one window
  after that, since the sets of their logs can be the same and their records not (seed 26,207,371). When no such
  checkpoint is the same it names the first later window they hold apart, if they do. That is what it covers: a difference in the
  first 220 s that lasts to 500 s, in runs of the usual 250 s. It says nothing of a difference that heals late, in a longer run
  (which is not gone on with) or in a window after 220 s; a run that heals between 250 s and 500 s passes, and the
  sweep prints its seed with the time from which the nodes held one record, and the latest of them. Check (i) sees only the windows in memory and (n) stops
  at the first window whose members differ, so neither saw the void of seed 21,211,889 stay on one side for good.

  The plan may make one member lie (OA-NOD-025), for a stretch or the whole run; (h) and (i) are then asked of the
  healthy nodes, which are those the plan does not corrupt, make lie or kill, and a compute fault at a healthy-disk
  node is still named within the stated bound. Checkpoints of different member sets are never compared as one.
  Tests: `tests/sim.rs`, `tests/check_settle.rs`.
- **OA-NOD-021** Each of twenty-five planted bugs in the machine, behind a switch used only by tests (publishing before the
  sync, trusting after one match, accepting a fetched report without checking its hash, choosing a side in an even
  split, peer data reaching the live lane, not relaying a peer's checkpoint, never naming a node, never revising a
  window for a summary that came late, a revision that drops a member, comparing checkpoints of different member sets
  as if equal, keeping the first of two summaries of a member, taking a relayed summary or checkpoint on the
  relayer's word, asking only the members that listed a report for it, leaving the members not heard out of the list a
  majority is counted of, letting a revision follow another at once, not searching for a difference between two
  records older than memory, deciding a naming on half of the list, trusting a restarted node at its eleventh match,
  counting its twelve matches without the row, a replay that makes the first lane wait, a read of the whole log
  for a session, not auditing a peer heard again after a silence longer than the memory, never filling the byte budget
  of a member again once it ran out, charging the summaries of windows older than memory to the bucket of those in
  memory, keeping no header of a window that leaves memory), is found by the checker
  within a stated number of seeds (4, 33, 115, 1, 16, 87, 1, 2, 64, 80 and 2 for the eleven before the last two, from the
  plans of those seeds; the seed of `no-replay-budget` was 80 before the replay went on in slices; `no-audit` is
  found by check (q) in a written plan that cuts two healthy nodes off from each other for longer than the memory with
  a member that equivocates (the L11 plan), and by none of seeds 7,000,300 to 7,010,874;
  `one-summary-bucket` by check (m) in a written plan of a cut-off and a flood; `no-kept` by check (m) in the written plan A of OA-NOD-059 (`tests/sim/events.rs`); `budget-stays-empty` by a test of the machine and by no seed,
  since with a bucket for old windows no member runs out of one in the 1,595 plans with a flood and a cut-off of
  seeds 31,000,000 to 31,089,999, and by check (m) at seed 23,109,341 with `one-summary-bucket` beside it),
  and the same seeds pass without it.
  Tests: `tests/sim.rs`, `tests/machine.rs`.
- **OA-NOD-022** One member that is dead or cut off does not stop comparison. A node waits `ABSENT_NS` (10 s) past the
  readiness of a window for each member's summary, then adopts the window with the summaries it holds and says which
  members it compares without; its checkpoint carries a cover: for each window since the first, which members'
  summaries it was built from and which are void (OA-NOD-025), kept as runs of windows that hold the same
  (OA-NOD-031). A summary that comes later for an adopted window is added: the node goes back to the state before the
  first window that changes, adopts the union, replays the windows after it and publishes revised checkpoints
  whose cover is above the one replaced in at least one window and below it in none, each written and synced before it
  is sent. A late summary whose reports are not all held yet is waited for `ABSENT_NS`, counted from the oldest late
  window, not from each (a member that lists reports it never serves makes every new window late again, and a wait of
  its own for each would hold every revision back for good). Checkpoints with different covers are never compared for
  a compute fault; a revision that is not above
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

  From memory a node goes back at most `KEEP_WINDOWS` windows (snapshots of the comparison lane, kept as
  OA-NOD-035 says). A revision of more than `REPLAY_WINDOWS_PER_TICK` windows is replayed on a second comparison
  lane, at most that many windows a tick, and the first lane goes on adopting, publishing and answering as before.
  One exchange at the end puts the second lane in its place: the cells, unions, points, snapshots, the node's own
  checkpoints, the `TAG_REVISE` records and the publications, all or none, so a node that crashes in the replay
  restarts with a log as if it had not begun. A change behind the window the replay is at waits for the next replay;
  one ahead of it goes in. A replay that began at most `REPLAY_AGAIN_TICKS` (2) ticks before begins again from the
  older window, letting the blocks it loaded go, so the proofs of a burst, which come over a few milliseconds and
  each from another peer, are taken in by one replay and not one after another (seed 24,007,051 replayed again for a
  proof that came 4 ms after the first). Check (o) holds a node to adopt each window within 4 s of its time while a replay goes on,
  and the revision of a whole lane of 914 windows took 457 ticks in the toy (OA-NOD-039).

  Further back, when a peer's claim shows members it lacks in a window older than that, or a peer asks about one, it
  reads its own log, at most once in `DEEP_TICKS` plus `DEEP_COOLDOWN` ticks, and by byte ranges (OA-NOD-037): the
  log is indexed, as its frames are written, by block of `keep_windows` windows, and a read asks for the ranges of the
  blocks the question needs. A session of `DEEP_TICKS` ticks holds at most `SESSION_BLOCKS` (4) blocks at a time
  and lets them go when it ends. It reads the blocks wanted, one a tick, those wanted most first: of windows a
  proof made void that a revision has still to take in, of windows its own search needs, of windows a peer's claim
  wants, and of windows a peer asked about. When it holds four, the block it read longest ago makes room for one
  wanted, once it has held it `SESSION_STAY` (6) ticks, or, for a block with a window that waits for a late member,
  that wait (`ABSENT_NS`) and 3 ticks; so a session reads at most `SESSION_READS` (44) blocks, and goes back to a
  block it let go when a proof wants it again. Before, a session went through the blocks in one direction only, and
  a proof for a window behind the ones it held waited for the next session: in seed 24,016,791 a proof for window 4
  waited from 165 s to 222 s and held back every search meanwhile. A summary that comes for such a window is not
  kept as it comes, since the window is not held, and the node asks otherwise only for what a claim shows; so while
  it holds the block it asks the member whose summary came, or that asked about the window and so has one, for that
  summary: `GIVEN_ASKS` (2) windows a tick, apart from its other questions. A node whose frames are late adopts
  nothing and makes no claim: in seeds 803 and 976 with battery and late frames its peers read their logs for it at
  105 s, asked nobody, held it to the wait of a read that brought nothing, and read again at 245 s, 5 s before the
  end of the run. A member that gives nothing when it is asked has made the node read for nothing, as before. It keeps what they hold (summaries, proofs that a member is void,
  adopted sets), asks for the summaries and reports it lacks and the proofs it lacks, goes back to the first window
  that changes (the snapshot of OA-NOD-035 nearest before it) and adopts every window again by the same rule, so
  both sides of a long partition end at the same union. A replay loads the blocks it is about to adopt, at most
  `REPLAY_BLOCKS` (2) at once, and drops those it has passed. A range that comes cut or fails its check is a damaged
  disk, handled as at the start of the node, never skipped. The set of a window older than memory is kept with the place
  of its frame in the log, and only a frame further on replaces it, in whatever order the ranges of a block come. A
  revision that writes a newer set of a window it does not hold drops the set it had of it, and when a read of the
  block is on its way the new frame is read with it; one that only replays such a window leaves its set as it is, since
  no new frame would bring it again. Before, a node kept the older set while the block was on its way, or took it from
  a range that came last, took the next change of the window for one that changes no record, and its record differed from every other's for good with the same sets in its log (seeds 26,207,371 and
  26,304,473). A proof of a window older than memory that the node makes
  itself (OA-NOD-032) has it read its log without anyone's question; a peer whose search found nothing waits the
  same 80 ticks, doubling up to an hour.

  What two nodes lack of each other in windows older than memory is settled only while both have their logs open. A
  read of one with the log of the other shut brings nothing and doubles a wait, so two honest nodes whose reads fell
  apart once (a link that lost messages, a restart) read in turn: in seed 21,006,502 they were apart in 38 windows at
  500 s, in 5 at 650 s and in none at 700 s. So a node says how many ticks more it does not read for a peer (`LogWait`), when a
  read for that peer brought nothing and again when the peer asks for a window older than memory in the wait, and
  a node told so does not read for that peer before then either: both wait for the later of the two waits and read
  together. Said once, it could be lost in the disturbance that made the read empty, and the peer then read alone and
  doubled its wait. So while its log is shut the node says it again every 10 ticks to each peer whose wait runs. With
  the log open, or a read on its way, it says nothing: the peer may be served then. A told end of a wait that is at
  most 2 ticks later than the own one leaves that as it is, since the ticks of two nodes lie up to one apart and a
  message takes one, and the two would otherwise put the end off for one another for good. The message is one number
  of 8 bytes: 69,120 bytes a day to one peer at most. Over 600 seeds of the toy it was sent 9,137 times, and 3,245 when
  said once and when asked only, among 8.7 million messages, with 1,006 log reads for 1,005. A read alone is still
  possible in the up to 10 ticks before the wait is said again, and while the repeats are lost too. A told wait only
  ever puts a read off, by `DEEP_BACKOFF_MAX` at most, so it adds no read to those of L7. A search
  whose next windows are in the log only, and older than the windows whose headers a node keeps, is put off to the same
  time (OA-NOD-032), and an audit too (OA-NOD-043).

  A wait keeps a member from causing a read, and not from being served by one. In a session that another member or a
  proof caused, a member that waits is served from the places the others leave: a block that its questions or its
  claims want is read only in a tick in which no other wants one and while the session holds fewer than
  `SESSION_BLOCKS`. That block gives way at once to the next one wanted for another, without the `SESSION_STAY` ticks
  of theirs. So it causes no session, does not make one longer, and takes no place from a member that does not wait.
  It is told the wait (`LogWait`) only when the session has no place for it. A search is still put off by any wait
  of either side: it needs the node's own log open as well, and serving is enough because the peer's claims, read in
  such a place, show the difference without it.

  A revision publishes the windows from the first whose members changed on. A window before that one, adopted again
  only because the snapshot gone back to is older, has the checkpoint the node published. If it comes out another way,
  the engine computed wrong one of the two times (its memory was damaged): the node publishes no second checkpoint for
  the same members, which is what a liar does, and leaves its own of that window out of every comparison, as a
  restarted node does whose replay gives another checkpoint than the one it had published.

  A member whose claims or questions made a node read for nothing waits twice as long each time before it can cause
  another read (a member whose claim wants only windows memory still holds, a late one past the horizon, has asked
  for no read and is not made to wait: seed 26,016,183 had both members wait for a read one of them asked for, and
  the next read came after the end of the run): 80 ticks, then 160, up to `DEEP_BACKOFF_MAX` (3,600 ticks, one hour). A read that was followed,
  within the `DEEP_TICKS` the log is kept, by a replay in which the reports of a window older than its memory change (which
  only what the read brought makes it do) forgives the members it was for, so an honest member after a real partition
  heals at the same speed as before. A replay for a window in memory does not count, though the same revision takes in a
  member of an old one: a liar that gave an old empty summary and a proof for a recent window in one tick was
  forgiven each time, and had a read every 80 ticks. A read in which a window gained a member and no report, so that nothing was replayed, forgives
  nobody and starts no level again. The first such read of a member that has no wait sets its level to 80 ticks and
  is not waited out (seed 22,100,482 waited 140 s more for one); each after it doubles the wait as a read for nothing
  does. Forgiven for it, a liar that keeps back its summaries and gives an empty one a read had a read every 80
  ticks; now its reads are at 0, 80, 300, 680, 1,380, 2,720 and 5,340 ticks and then 3,660 apart, 29 in a day. A member's wait is forgotten once `DEEP_FORGET_TICKS` (18,000 ticks, 5 h) have passed since it ended,
  so an honest member that is down for a stretch seven times, more than 5 h apart, is waited for at the first speed each
  time. Forgotten after an hour, as it was, a liar that kept quiet for that hour after every fourth read had 71 reads a day;
  after 5 h, 4 to 8 reads a time give 20 to 27, fewer than the 29 of one that goes on. A liar that asks whenever it is allowed gets 29 reads of a node in a day (reads at 0, 140, 360, 740,
  1,440, 2,780 and 5,400 ticks, then 3,660 apart). Check (l) and the fault `InflatedCover` are the lie and the
  check.

  A window that waits for a late member is kept in memory past the horizon, up to the windows that become ready in
  that wait, a replay of the memory and two ticks (`late_windows`: 3 for the toy with 6 windows kept, 4 for a node),
  so a summary whose reports come just as its window would leave memory is taken in (seed 25,016,934: the reports
  were held up by a partition, came as the window left memory, and were dropped with it until a read of the log
  found them again 30 s later). A summary no one backs with reports holds no revision back after `ABSENT_NS`. A gap longer than the log is not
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
  and without the exchange of what nodes hold end with different values for ever (a deadlock of TLC).
  `docs/tla/NodeSearch.tla` adds a memory: a node forgets a window and no longer takes or passes on summaries of it,
  and two nodes that took X and Y of the same window before they forgot it end with equal covers and different
  records unless the search of OA-NOD-032 gives one the header of the other (the variants without the search, and
  with it only for windows both hold, deadlock with records that differ). Run by `tools/check_node_model.sh`,
  in the workflow `node-model.yml` when a model changes.
- **OA-NOD-025** What a member contributes to a window is a value that only goes up: nothing, one summary, void. Two
  different summaries signed by one member for one window, or a signed summary that lists a report proved to belong
  to another window (OA-NOD-027), make that member void for that window: its reports are left out of the window.
  The proof is logged, synced and passed on to every peer once, answered to any peer that sends the member's summary
  of the window or asks what the node holds of the window (also when the node took the proof before any summary of the
  member, and so holds none), and published as a notice naming the member. A proof of two summaries holds the two signed headers
  (OA-NOD-026), at most 144 bytes (`proof_bytes_max`) whatever the summaries' sizes; a proof of a report of another
  window holds the summary and the report. The join does not depend on the order, and an honest node never signs two
  summaries (its summary is synced before it is given to anyone, OA-NOD-017). Claims with equal covers and a different record (inputs,
  size or root) start the search of OA-NOD-032, with that peer, whatever the age of the window the two differ in, so
  the contradiction is found where the nodes still hold both summaries and where they no longer do.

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
  released one a second. A ninth, a member that gives no summary of any window for a whole memory and then a valid
  first summary of each at once, is in no seed's plan and is made by four tests, the same, in the form of two
  summaries of a window, in two halves 30 s apart and for 300 windows (L9). A tenth, two summaries of every window
  with a node cut off from the others for longer than the memory, is in 15 of 100 of the plans of four
  members or more, with a node corrupted or not, if the plan stays admissible (the search of OA-NOD-032).

  What one lying member can still do, each with its number (the lane at its cap of 32,768 reports a window,
  OA-NOD-028; a day is 86,400 ticks and 17,280 windows):
  (L1) take its own contribution out of the windows it lies about (void, once for each window);
  (L2) keep a compute fault from being named, by giving no claim, when the right claims are not more than half of the
  list without it (a member not heard counts in the list, so one that is silent is one of the half; with a
  majority without it the naming is made and nothing it does undoes it);
  (L3) make a node wait `ABSENT_NS` (10 s) for its summary of each window;
  (L4) make a node go back and adopt windows again, at most twice for each window of its own (its summary, then its
  void), each revision paid for by the wait of OA-NOD-023: a node replays at most `REPLAY_WINDOWS_PER_TICK` windows a
  tick on average, and one revision more than that in any minute;
  (L5) make a node write to its log, in a day at most: 18,193,202,064 bytes of summaries of it for the windows in
  memory and ahead (a bucket of 69 summaries of 1,048,656 bytes, 72,357,264, and a refill of 209,732 a tick for 86,400
  ticks), and as much again for windows older than memory (a second bucket of the same size), 36,386,404,128 bytes
  in all, and a full bucket more of each (144,714,528) for each restart of the node, whose buckets start full. The second
  half is no more in the long run, only sooner: a window is charged once, so what a member makes a node write is at
  most one summary for each window the network has had, 1,048,656 bytes each, 18,120,775,680 for the windows of a day, and
  a member spends the second bucket only on windows it kept back before; 18,193,202,064 bytes of proofs against it if
  each is a summary and a report of another window, which is one a window at most because it is void for the window
  after, or 2,488,320 bytes if each is two headers (17,280 of at most 144 bytes); and 177 million bytes of
  checkpoints (a bucket of 128 KB and a refill of 2 KB a tick);
  (L6) make a node hold in memory of it at once at most 76,551,888 bytes of summaries (one for each of the 69
  windows from the oldest kept to 4 ahead of the one adopted, and of the 4 older that are kept while one of them
  waits for a late member, OA-NOD-023) and as much of proofs, and, of older windows, the summaries in the blocks of
  the log a session and a replay hold (6 blocks of 64 windows, OA-NOD-037: 402,683,904 bytes), which are the same
  whichever bucket let them in; the first two are what check (j) holds
  the toy to (69 times 2,128 bytes, twice, for the 64 windows the hoard plans keep, 45 for 40 and 11 for 6);
  (L7) make a node read blocks of its log, once at the first claim or question of its that wants a window older than
  memory, and again only after 140 ticks, 220, 380, 700 and so on, doubling up to an hour: 29 reads in a day, each at
  most `SESSION_READS` (44) blocks of `keep` windows, 1,276 blocks in a day, that is at most `1,276 * B` bytes
  where `B` is the bytes of the largest block, and not `29 * L` for `L` the bytes of the log, which is what a read of
  the whole log was (OA-NOD-023, OA-NOD-037). That is the limit by every route but two: claims and questions for
  nothing, empty summaries kept back and given one a read, those with a proof for a window in memory beside them, a
  search put off, and a wait left to be forgotten (OA-NOD-023, each with its test). The first route left open is a summary
  kept back that lists reports. Given one a read, each changes the reports of an old window, as what an honest member
  brings after a cut-off does, and the node cannot tell the two apart; so the member is forgiven each time and has a
  read every `DEEP_TICKS` plus `DEEP_COOLDOWN` (80) ticks, 1,080 a day, of at most 44 blocks each, 47,520 blocks, and
  as many replays, each at the rate of (L4), which read the blocks from the window given on. A replay from a day back takes 2,160 ticks
  or more, longer than the time between two reads: the replays then follow each other without a pause, are fewer than
  the reads, and searches of the node begin only between them. A member has one such summary
  for each window it kept back, 17,280 for a day. Measured in the toy with blocks of 2 windows, a read every
  80 ticks and 46 to 50 blocks a read, those of its replay with them, of a log of 23 (`tests/machine.rs`). The second is a proof against the member itself for a
  window older than memory (two signed summaries of one window): the node reads its log for the proof and no member's
  wait holds that read, so one proof at a time gives a read every 80 ticks too, once for each window at most, each
  published as a void. No test covers the second.
  It can also put off the reads the node would make for it, by saying it reads its own log only later (`LogWait`, OA-NOD-023), by an hour at most each time, and nobody else's;
  (L8) be named in a notice, for a void, for running out of its budget (once for each stretch of the lie), or as the
  holder of a claim that contradicts another of its own;
  (L9) hold back a whole memory of summaries and give them at once: it gives no summary for 64 windows and then a
  valid first summary of each, all at once and in an order of its own for each peer. Each is for a window of its
  own, and the bucket of a member holds one for each window a node takes (`summary_budget`, 69 for 64 kept), so every
  node keeps every one on arrival and the nodes hold the same member set of each window as soon as they are
  processed: the hoard costs one revision of the memory (64 windows, 32 ticks at the toy's 2 a tick), not the 240
  ticks that a bucket of 16 took. In the test the sets of the three healthy nodes are equal within `flood_lag_ms`
  (46 s) of the burst (measured: at once, within the second the test reads them at) and a compute fault begun 15 s
  after it, in a network of five (the hoarder, the node that computes wrong and three healthy), is named at once by
  the three, which are more than half of the list (the burst at 345 s, the fault at 360 s, named at 360.3 s, and at
  384 s when the second half comes at 375 s: the revision the burst costs comes before the naming)
  (`a_member_that_gives_a_whole_memory_of_summaries_at_once_costs_one_revision`); with a bucket of 16, 40 of the 64
  windows differ 5 s after the burst and the fault is named 243 s after it, which the test fails on. The same
  with two summaries of half the windows, for every window it hoarded, those older than the memory of the peers
  too (28 windows void at each of the three healthy nodes, the oldest, window 4, older than the 64 kept,
  `..._two_ways_is_void_for_them_and_costs_one_revision`; the open finding of seed 9 and check (b) is closed by
  the naming rule of OA-NOD-030 and the search of OA-NOD-032), and in two halves released 30 s apart (the sets are
  equal within `flood_lag_ms` of the second and the fault is named 37 s after it,
  `..._in_two_halves_30_seconds_apart_costs_two_revisions`). No node said a member ran out of its budget in any of
  them. The argument is the one of OA-NOD-028. A silence of 300 windows (1,500 s) is measured too, which replaces
  the measure of 120 windows and the toy that stopped at about 700 s (its capacity is now 32,768 reports and a
  run of 1,700 s with 64 windows kept is made by `Fault::Memory`,
  `a_hoard_of_two_summaries_for_three_hundred_windows_is_found_and_costs_one_revision`): a node refuses a summary
  of a window older than its memory except in the session in which it reads its log, so the 236 windows older than
  the 64 newest are given to no one and are held by no one, the 64 newest are taken as in the case of 69, no
  notice of a budget is said, the sets are the same at once, and the compute fault begun at 1,515 s is named at
  1,542 s (42 s after the burst, the same 30 s and the revision). What it held back of
  windows older than memory comes in while a node reads its log, from the bucket of those windows: 69 at once and one
  more for each 5 ticks, so a member silent for N windows, N above 133, keeps the oldest of them apart between two
  nodes for about (N - 133) * 5 ticks after it gives them. The windows in memory do not wait for that. With one bucket for both
  they did: a node back from a cut-off took 11 windows of its memory and 7 of its log from a member that
  flooded, was left with a bucket that filled for one window a period while the member signed one a period, and
  refused its summary of one window for 36 s, which its peers held (seed 28,611,365);
  (L10) choose when it releases a summary: a window it has not finished lying about can be revised for as long as
  the window is in memory, once for each value it releases, each time within `flood_lag_ms` of the release (check
  (m) counts from the last value of the liar for the window or any before it to first reach a healthy node, and
  a copy of a value a healthy node already had does not move that start; a summary released 70 s after its
  window was ready passes, `a_summary_released_70_seconds_after_its_window_is_ready_passes_check_m_counted_from_the_release`);
  (L11) give two different checkpoints of one window to two nodes that cannot reach each other for as long as the
  window is in memory (64 windows, 320 s): the claims are compared only while their window is in memory, so
  nothing compares them then. This is now found, not withdrawn: when the two talk again each has not heard the other
  for longer than its memory, asks for its digests of the blocks of the gap, finds the block of the claims apart,
  reads the claims of it from its log and a healthy node says the member equivocated within `audit_bound_ms`
  (OA-NOD-040 to 047, check (q), `check_e_asks_for_an_exposure_only_of_nodes_that_met_while_they_held_the_two_claims`).
  What stays of L11, and nobody says: a cut-off that lasts to the end of the run, or longer than the digests
  are kept (seven days, `DIGEST_KEEP_BLOCKS`); two claims of
  which one was not logged (a member that emptied its bucket of claims: only a claim that is within the bucket and
  larger than the last is written); a peer a node never heard from since it started (it is not heard again, so
  nothing is blind to it). A claim changes no record and no set, and a naming asks for more than half of the list
  whatever one member says.

  What it cannot do, each with the check or test that shows it: make an honest member void or accused (check (a),
  12,800 seeds; seven of the plans of B in OA-NOD-059 fail it, and whether a member's lie is part of them is not known); put its words in another member's mouth (OA-NOD-026, `tests/machine.rs` and the forged relay of
  `tests/sim.rs`); keep honest nodes apart on the set of a window for longer than `flood_lag_ms` after the last
  value of its own for the window or any before it reached them, while it floods (check (m),
  `a_member_that_floods_valid_summaries_does_not_keep_honest_nodes_apart` and
  `a_flood_of_valid_summaries_in_a_run_that_keeps_forty_windows_does_not_keep_nodes_apart`), or, with a whole memory
  of summaries at once, for longer than one revision of the memory (L9; it was not so in plan A of OA-NOD-059, which passes since the nodes keep the headers of OA-NOD-032); leave two honest
  nodes that hold the same members in every window with records that differ for good, whatever the age of the window
  the two summaries it signed are in, up to the limits of OA-NOD-032; in plan A of OA-NOD-059 it did, until a node kept the headers of the windows that leave its memory (the search of
  OA-NOD-032, check (n) in 12,800 seeds, and
  `two_summaries_held_on_the_two_sides_of_a_cut_off_longer_than_the_memory_are_found_after_it_heals` with 6 and 64
  windows kept); stop comparison or naming for good, which follows from those bounds; make a node keep or write
  more than L5 and L6 (check (j)); make a node read its log or replay
  its windows at a rate it does not pay for (checks (l) and (k)); or make an honest node stop (check (a)). What it
  can do to comparison is to hold it back for the times in L9 and L10, and to keep a naming from being made as in
  L2. Two members that lie
  together are not covered (two claims with two holders each remain a split that nobody decides, and it is
  reported). What the network cannot decide, and the plans leave out: more than half of a list making the same wrong
  result, which would be the majority. A member that is dead or cut off stays on the list and counts
  in it. One leaves the count when the authority takes it off the list (the simulated one does for a node whose log
  is damaged) or when it is void for the window, and the plans leave out those in which the members that compute
  wrong could be more than half of what is left then (`admissible`).
  Tests: `tests/machine.rs`, `tests/sim.rs`.
- **OA-NOD-026** Summaries and checkpoints carry a tag of the member they are of, and the machine is given an `Auth`
  that signs for it and verifies (member, bytes, tag); a summary or checkpoint whose tag does not verify for the member
  it names is dropped and counted, whoever sent it (relayed or direct). The tag of the simulator is made by an
  authority that knows what each node really signed; it stands in for a signature, and no cryptography is written
  here: the real key arrives with the signing of stage 2. Until then a tag proves a member said it only inside the
  simulator. What a member signs for a summary is a header: a domain string, the window, the number of leaves and
  the hash of the sorted leaf list (`InputHasher`: SHA-256 over a domain string and the 32-byte leaf hashes in
  order; it is neither a sum nor an XOR). The hash does not hold the count: the header carries the count beside it,
  and since each leaf hash is 32 bytes, two lists of different lengths are different byte strings and so have
  different hashes unless SHA-256 collides. The signature therefore covers the list as much as one over all of it
  would, and a proof that a member signed two summaries of a window is two headers (OA-NOD-025). A node signs once:
  each of its own summaries when it freezes it (the tag is kept with the summary in the log) and each version of
  its own checkpoint when it first wants to publish it (the tag is kept with its mark and in memory), and nothing is
  signed again when it sends it again, answers a pull, replays its log or restarts. Stage 2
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

  Summaries of a member for the windows in memory and ahead, its summaries for windows older than memory, and proofs
  against it, are charged to three buckets of its own. Each fills by one summary of
  `Engine::MAX_ITEMS` reports (32 bytes a report and 80 more) each window period (5 ticks), so the refill is always
  what a member can validly sign for a new window, and holds one for each window a node takes a summary of at once (`summary_budget(max_items, keep_windows)`: the
  memory kept, `SUMMARY_AHEAD_WINDOWS` ahead and one more, 69 for 64 windows), which limits bursts only. The
  argument, which can be checked: a summary is charged only when the member has none for that window, a second
  for the same window is a void and charged to the bucket of proofs (two headers, 144 bytes), a copy relayed by
  another node or one the node already has is not charged, and a summary of a window outside those it takes is not
  kept or charged; so what a member that signs only what is valid can be charged is at most one for each of those
  windows at once, and one more for each window period after, which is the refill. A member that held back the
  whole memory therefore gets all of it in at once, in any order, at every node. It does not hold when a node opens
  windows faster than its member signs them (a node that catches up on a backlog, 6 windows in 10 ticks in the
  test), and a node that restarts has its buckets full again; summaries restored from its log are not charged. A summary or proof that does not fit is not kept now and is asked for
  again (the pulls ask every tick), so an honest member that catches up is delayed and never refused.

  The summaries of windows older than memory, which a node takes only while a session or a replay holds the block of
  its log, are none of the windows the argument counts, so they have the bucket of their own. Charged with the others they took what the
  argument leaves for the windows in memory (seed 28,611,365, L9). The log keeps each summary that was charged, and a
  block read again brings it back, so a window is charged once and to one of the two buckets
  (`summaries_of_windows_older_than_memory_take_nothing_from_the_bucket_of_those_in_memory`). What the two let one member cost a
  node is then bounded twice: over any stretch, by one summary for each window the network has had by then, as with
  one bucket; and in a day, by two buckets and two refills (L5).

  The node
  publishes a notice naming the member once for each stretch of refusals (`Notice::Budget`, within
  `budget_episode_ticks` (the windows kept and ahead, 5 ticks each) of the last), and counts them. Only a node
  catching up faster than its member signs, and one given more than 69 windows older than memory in one session, reach
  it with what is valid (the machine test
  `the_bucket_of_a_member_holds_every_window_a_node_takes_a_summary_of_at_once_and_runs_out_only_when_windows_open_faster_than_the_feed`
  reaches it directly: 17 summaries sent, 20 ticks, 2 refused, one notice, all kept 30 ticks after); no run of
  the 6,400 seeds reached it. Everything else that is invalid (too large, unsigned, far windows, a second
  summary of a window) is dropped or voided before it is charged. The bucket is the backstop on the bytes a node
  writes, not what a member that signs only what is valid can run out. A compile-time assertion for each engine requires that the
  largest summary and the largest proof (two headers, or a summary and a report) each fit a bucket that is empty to
  full.

  For the lane at its cap of 32,768 reports a window (`MAX_EVENTS_PER_WINDOW`, `1 << 15`): a summary of at most
  1,048,656 bytes, a refill of 209,732 bytes a tick, a bucket of 72,357,264 bytes (69 summaries). The most a liar can make a node
  write in a day (86,400 ticks) from one bucket is the bucket and a refill for each tick: 72,357,264 + 209,732 * 86,400 =
  18,193,202,064 bytes, so 36,386,404,128 of its summaries, from two, and 18,193,202,064 of proofs against it if each is a summary and a report (two
  headers are 17,280 proofs of at most 144 bytes, 2,488,320 bytes). The committed ZAU excerpt has 60 windows of
  27,255 reports, the largest 497 reports (a test in `tests/lanes.rs`), so the cap is 66 times the largest window
  of the excerpt; the hour measured by `oa-lateness` for the whole of the US has 4,425,128 reports, 6,146 a window
  on average (its largest window is not measured), so the cap is 5.3 times the average of the country. For the toy
  (`MAX_ITEMS` 64, honest windows of at most 15 reports): a summary of 2,128 bytes, 426 a tick, a bucket of 23,408 (keep 6), 95,760 (40) or 146,832 (64).
  `MAX_EVENTS_PER_WINDOW` and `Engine::MAX_ITEMS` are the one place that changes all of this.

  A window an honest node holds above the cap is counted and left out in the order the reports arrive, so two
  nodes may hold different reports of it; each lists at most the cap, so no summary is refused, and each adopts the
  union of what they list, which may be above the cap (`Lane::adopt` and the toy's `adopt` take the whole set
  they are given). Nobody is named, voided or stopped for it
  (`a_window_larger_than_the_cap_at_honest_nodes_names_voids_and_stops_nobody`).

  A network of more than 64 members is refused (`Machine::new`). Check (j) holds the log of a healthy node under a
  fixed ceiling in every run, and the bytes it holds of one member under what a bucket of summaries and
  one of proofs let in over the run, which holds whichever bucket a summary came from, a window being charged once. Check (m) holds the healthy nodes to one member set and one checkpoint for each window ready while a
  member floods with valid summaries within `flood_lag_ms` of the last value of it that reached them.
  Tests: `tests/machine.rs`, `tests/sim.rs`, `tests/lanes.rs`.
- **OA-NOD-029** A node lacking a report that a summary lists asks, in turn, the members that listed it and then every
  peer whose own checkpoint for that window or a later one covers the member that listed it, one of them a tick, so a
  member that gives a report to some peers only does not leave the others behind. A member that listed it is first,
  as it must hold it; a peer that covers the member may have adopted another summary of it, without the report. Nobody
  is asked again before each of them was asked once. A report of the node's own is asked of those peers
  too when a flipped bit spoiled it in memory: before, it was asked of nobody, and a replay that reached the window
  waited there until the window left memory and came back from the log (seed 25,033,074: 100 s). A report of a window
  the node adopted that is lost in memory is also read again from the node's own log, which has it, one read of the
  block in `DEEP_COOLDOWN` ticks at most: when no peer had taken it in, a replay in the second lane stood at the
  window for good, every later revision waited behind it, and two healthy nodes held different members of a window to
  the end of the run (seed 29,307,895). The search of OA-NOD-032 is not made for that: it is for equal members and
  different records. A report that a
  flipped bit spoiled in memory is also replaced by the copy of the log when the node reads the log, and a peer refuses a copy that does not hash to its
  leaf, so a node does not pass the spoiled one on for good. Tests: `tests/machine.rs`, `tests/sim.rs`.
- **OA-NOD-030** A node names a member for a compute fault only when more than half of the members hold the other
  claim. For a window the node takes the members the list has for it, less those it holds a proof against (void for
  the window, or shown to give two claims); that is N. A claim is decided when the members that hold it, with the
  inputs of the node's own claim and the node among them, number more than N/2, and each member whose claim has those
  inputs and another state is named. Otherwise nobody is named, and a difference is published at once, as `Split`
  (two claims with two holders each) or `Disagree`. A member not heard from counts in N whatever the time, and no clock
  enters. A claim that comes later can only add holders, so the order of the claims does not change who is named, and a
  naming that is not made yet is made when the claims come. A proof against one of the holders that comes after a
  naming can leave the others at half of the list: the naming is not taken back. A claim a peer passed on (`Relay`, signed by the member) counts as the member's own
  when none came from it. The decision is `majority_checkpoint` of `oa-record`, beside `agreed_checkpoint`: that one
  chooses the record to rebuild a node from, where two peers that agree are the most that can be asked for, and a
  naming is a charge. The cost: with one of four members down and one wrong (two of four) the difference is
  reported and nobody is named until the member is back or the list drops it; three against two of five is decided.
  Tests: `crates/oa-record/tests/note.rs` (every assignment and order of arrival up to seven members),
  `tests/machine.rs`, `tests/sim.rs` (the plans of the seeds that failed, written out).
- **OA-NOD-031** A cover is kept in memory, sent and logged as runs of windows that hold the same, each a count of 4
  bytes and the two masks of 8 bytes each (20 bytes), so a cover whose outages were all healed is one run: a day of
  17,280 windows is 20 bytes, with a hundred outages open at once at most 201 runs (4,020 bytes) against 138,240
  bytes of a mask a window. The worst case is a cell that differs from its neighbours in every window: 20 bytes a
  window, 345,600 bytes for a day, which only a member that is in and out on every window can make. The relation of two
  covers and the growth rank are computed over runs, equal to the window-by-window result. Tests: `tests/sim.rs`.
- **OA-NOD-032** Two nodes that hold the same members in every window can hold different reports in a window: a member
  signed two summaries of it and each took one (the first that reached it), and the window left the memory of both
  before the two summaries met. The record of a node (the root of its tree) carries every window before the latest,
  so the two are then apart for good, with equal covers and different roots, and compare nothing of any window after it:
  nobody asks for a summary that every cover already has. One search, whatever the age of the window, finds where two
  records differ. A node begins it with a peer whose claim shows its members and another record (inputs, size or
  root) for `SEARCH_AFTER_TICKS` (3), that it has heard in the last `SEARCH_STEP_TICKS` (10), when it is settled (no
  revision on its way, no window it owes one of, no proof it holds and has not gone back over, not reading its
  log); one search at a time, with one peer. A node goes back over a window in memory in the tick the proof comes,
  unless late frames hold the step of its comparison lane (OA-NOD-052), and then for as long as they last: its record
  of the window still holds reports it knows to be void, a search with that record would be answered with the proof
  it holds, make none, and after three times say that an honest peer's record is not what its summaries make
  (found with battery from 40 to 100 s and late frames from 103 to 170 s at seeds 994, 1172, 1197, 1282 and 1491:
  check (a)). So it begins no search until it has gone back over the window.
  (1) Narrow: the node keeps what its record held at each window it adopted (a point: size, root and inputs,
  72 bytes, 1,244,160 bytes a day, in memory, rebuilt by the replay of a restart) and asks the peer for its own at up
  to `PROBE_WINDOWS` (64) windows spread between the last window known to agree and the one the claim says differs,
  the last of them that one, and takes the first that differs and asks again inside that gap, so one window in 17,280
  (a day) takes three questions. (2) Scan: from that window, 64 windows at a time, up to `SEARCH_SCAN_WINDOWS`
  (1,024), the node asks for the hash of the inputs of each window, and the windows whose inputs differ (at most
  `SEARCH_HEADS_WINDOWS`, 256) are the ones to look into. (3) Headers: 64 windows at a time, all of one block of the log, the peer sends the signed
  headers it holds of each member (56 bytes each; for a member it holds void it sends the proof), the node verifies
  each tag, and two different headers of one member for one window are `Proof::Two`: the member is void for the
  window, the proof is logged and passed on as any other, and the node goes back over the window by the deep path,
  at the rate of OA-NOD-023 for revisions (a node that made a proof of a window older than memory reads its own log
  for it without being asked, and the windows it owes are struck off, member by member, by the revision that makes
  the member void in them, so a revision of another window leaves them owed and a proof whose window left memory
  before a revision took it in is owed too; a copy of a proof it has already gone back for, whenever it comes, asks for nothing). A window older than memory has its summaries
  in the log only: both nodes read it, as for any question about a window older than memory (OA-NOD-023), and the
  blame for a read made for nothing is the one that exists. A node does not read its log for a peer during that
  peer's wait (80 ticks after a read that brought nothing, doubling to an hour), and an honest peer is in that wait
  for honest reasons: a read made for it while a link lost messages brings nothing. So a node keeps the signed header
  of every summary whose window leaves its memory, for the last `HEADS_KEPT_WINDOWS` (1,024) windows, in memory, by
  window and member (56 bytes each: 229,376 bytes with 4 members, 3,670,016 with 64). They are the headers of every
  summary its log holds of those windows: a summary comes into memory when it is taken and when the whole log is read
  at a start, and leaves memory only where its header is kept first; so what two nodes find by them is what they would
  find by their logs.
  While it does not read its log for the peer of a search it compares those: it asks for the headers of the windows it
  kept, and a node asked by a peer it does not read for answers from the headers it kept (of a member that is void in
  the window too: the peer makes the proof itself if its header is another). The two headers are the proof whichever store they came from, and each node then reads its log for
  the proof by itself, which waits for nobody. So the wait of one honest node for another does not hold a difference
  between them, and a peer that lies makes the node read nothing by a search over kept headers. (4) If the headers are all the same, the record of one of
  the two is not what its summaries make (the peer's fault, or a corrupted record of the node's own): it is said
  (`Notice::Record`), and the peer is not searched with again until it has waited `SEARCH_WAIT_TICKS` (80), doubling
  up to `DEEP_BACKOFF_MAX` (an hour), as for a read of the log for nothing. Only a claim of a window in memory
  shows a difference: one of an older window is not renewed by a revision of either node, and the two old claims
  would hold against an honest peer whose record is the node's by now (seed 24,303,065). So is a peer that does not answer a
  question for headers in `SEARCH_TIMEOUT_TICKS` (100) while it is being heard, or whose
  answers show a record that is the node's in the window its own claim differs in; a peer that has gone quiet, down
  or cut off is not held to anything, and is searched with when it speaks again. Nor is one that is heard and does
  not answer a probe in `SEARCH_STEP_TICKS`: a link that drops half of what it carries loses the question or the answer
  each of the four times it is asked more often than not, and an honest peer held to a wait for it would be apart from
  the node long after the link is good again. The search with it ends and the next claim that shows the difference
  begins another. Of the peers it could search with the node takes the one it searched with longest ago, so peers
  that never answer keep it from an honest one for at most one search of 10 ticks each. A question is asked again every
  `SEARCH_RESEND_TICKS` (3), so over slow links one is answered twice: an answer that is not for the question the
  node is at (a copy that came late, after it went on to the next) is not taken and blames nobody (seed 3898 of the
  first sweep of the search blamed honest peers for it, and the nodes then held different records for 70 s). A
  search that was settled meanwhile by something else (the claims no longer differ) or whose answers did not fit
  because the peer was revising begins again, twice, before it blames anyone; one that begins again after an answer that came at once waits
  `SEARCH_RESEND_TICKS` first, since a peer that has just found the proof itself has another record before its
  proof and its claim reach the node (asked three times in one tick, an honest peer was blamed, seed 24,008,966).
  A peer is blamed only while both the claim the search was for and its newest claim of a window in memory show another
  record: a newest claim that agrees with the node's agrees in every window before it, whatever an older one showed, and
  one that differs for a later window says nothing of the window asked about (seed 26,006,358). A search whose next headers are in the log only and not
  among those kept, while the
  node does not read its log for that peer (a wait of its own or one the peer told, `LogWait`), first asks about the
  windows found whose headers it has at hand, those in memory and those kept, before the others: asked in the order of
  the windows, a window in memory waited behind an older one and left memory too, and then the next (13 windows in the
  plan A of OA-NOD-059). If it made a proof with those it ends as a search that found something, and the next one is
  for what is left. Otherwise it is put off: it says
  nothing of the peer, lets others be searched with, and begins again when that wait is over and at least
  `SEARCH_WAIT_TICKS` later. It counts as a search that found nothing, doubling the peer's wait, unless a revision
  changed one of the windows found since: what the peer answered about those may then be out of date. A revision of
  any other window is no reason, for live traffic makes one all the time. So a peer that answers and then puts off is
  searched with as often as one that finds nothing, and once more for each late member the node takes in in a window found.
  Asked for the headers of windows in more blocks than a session holds, a peer could not read them in one session
  and never answered (seed 24,007,051): asked a block at a time, it reads one block for each.
  What a search costs: a probe 512 bytes and its answer at most 5,120 (64 points of 80 bytes); a full search of a day
  at most 18,432 bytes sent (3 narrowing probes, 16 of the scan, 17 asks for headers, one for each block of the
  1,024 windows scanned) and 1,014,784 received (the
  headers of 64 members of 256 windows being 917,504 of them). What a peer can make a node send is held by a bucket
  of answers for each peer: `ANSWER_BURST_BYTES` (1,048,576) filled `ANSWER_REFILL_BYTES` (2,048) a tick, at most
  177,995,776 bytes a day to one peer; and what it can make a node do beyond that is the reads of L7 (29 sessions a day, of blocks) and
  the proofs of L5, each charged to the bucket of proofs of the member it is against. Peers that never answer probes cost it,
  all together, at most four probes of 512 bytes each 13 ticks, 13,613,056 bytes a day. A peer that makes the node
  search for nothing costs it one search in its wait: 29 a day (at 0, 80, 240, 560, 1,200, 2,480, 5,040 and
  then every 3,600 ticks), 534,528 bytes sent, if it goes on without a pause. The wait of a search is forgotten an hour
  after it ends, so a peer that stops after four searches until then causes four in 4,800 ticks: 72 a day at most,
  1,327,104 bytes sent. No other peer's search is slower for it. Cost kept in
  memory: 72 bytes a window, kept for every window of the run, as the log keeps them, and the headers of the last 1,024
  windows above.
  Bound between two honest nodes that can talk, hold the same members in every window and differ in windows no more
  than 1,024 back: each holds the proof of every such window within 4 ticks (a claim that shows the difference),
  `SEARCH_AFTER_TICKS` (3), 2 ticks for each question (3 to narrow, one for each 64 windows scanned, one for each block
  with a window that differs: 5 for one window, 36 at most) and `SEARCH_TIMEOUT_TICKS` (100) for each other peer whose
  record differs, counted from the later of the network being whole and the node being settled; and the wait the peer
  is in for searches that ended without a proof, which is none when there was no such search in the last hour, 80 ticks
  after one and twice as long after each more, 3,600 at most. An honest peer is in it when an ask for headers stayed
  unanswered for 100 ticks while the peer was heard (a link that loses nearly all it carries), or when its answers did
  not fit three times; it is the wait that bounds what a peer that lies can cost, so it cannot be left out. The bound
  is therefore 7 ticks, the questions and the other peers after a loss that ended no search so, and an hour more at
  most whatever the loss. No wait for a read of the log is part of it. Then each goes back
  over the windows by its own read, within `settle_ms`. Limits: a window more than 1,024 back (85 minutes at a node) is
  compared from the logs as before, after the wait; a search scans 1,024 windows from the first that differs, so a
  difference further on than that waits for the first; the headers an audit asks for (OA-NOD-043) are compared only
  from what the node holds, and its ask is put off as before.
  Bound: from the heal of a cut-off, the first window is found in a second or two (the claims of the two sides cross,
  3 ticks, a question and its answer) and the nodes hold one record for every window within `heal_bound_ms`, the bound
  check (n) holds a run to (plan A of OA-NOD-059 failed it while a search waited for a read of the log, and passes with the kept headers above): `ADOPT_BOUND_MS` (60 s) plus one tick for each `replay` windows the run had
  made up to the last fault (a window is 5 s; for the toy `replay` is 2 a tick), and the times below are well inside it:
  measured with 6 windows kept and a cut-off of 60 s (the first window void 4.1 s after it, the 15th and last 12.1 s)
  and with 64 kept and a cut-off of 380 s (the first void 1.1 s after it, the 79th and last 37.1 s: the revision of 80
  windows at 2 a tick). Planted bug `no-kept`: no header is kept, and plan A of OA-NOD-059 fails check (m). Planted bug `no-old-search`: the search ends where the window it found is older than memory
  (found at seed 87, check (n); the same seed passes without it). TLA+: `docs/tla/NodeSearch.tla` models a node that
  forgets a window and holds one of two summaries; with the search every state ends with equal records, without it
  (`NodeSearch_NoSearch`) and with the search only inside memory (`NodeSearch_NoOldSearch`) TLC reaches a deadlock with
  records that differ for good. Tests: `tests/machine.rs`, `tests/machine/search_held.rs`, `tests/sim.rs`, `tests/sim/events.rs`.
- **OA-NOD-033** The simulator runs the regional engine as well as the toy (`RealEngine`, `src/sim/real.rs`), with the
  same plans, generator and checks: the live lane is a `Node`, the comparison lane a `Lane`, an input is one cutoff
  of the committed excerpt as the input log's own codec writes it (the one accessor added to `oa-regional-session` is
  `input_from_kind_and_body`) and an item is a report with its leaf. `oa-node-sim run` and `replay` take `--engine real
  --recording <path>` (the toy is the default); the recording is read once and shared by every node and seed, and the
  program runs from a copy, since the session refuses to hash an executable with two names. A cutoff is stamped with
  the whole second of the node's clock. A report measured after that second waits for the first cutoff at or after it,
  one more than a window ahead is left out, and a cutoff at a second the node has had is not given and its reports
  wait, because the engine refuses the whole of such a cutoff; what waited, what was left out and what the engines
  refused are counted over every node and printed by `run`. A node that computes wrong
  adopts a report whose altitude was changed after its leaf and the input hash were made, the same at every such node;
  a bit flip in memory applies a measurement no source made to both lanes and not to the record; one in a report breaks
  its leaf. A snapshot of the comparison lane is the runtime's own copy (`regional_checkpoint_clone`), and a lane
  replaced by its copy before every window has the checkpoints of one never copied, the drawn picture included. The
  ceiling of check (j) is six times the log of a quiet run, as the toy's is. Tests: `tests/real.rs`,
  `tests/machine.rs`.
- **OA-NOD-034** Each plan runs with the real engine and asserts what the nodes name, void and say, and not only that
  the checks pass: with no fault every window is adopted and nothing is named, voided, revised or refused; a node
  that computes wrong is named by every other node and by nobody else, and the planted bug `never-name` fails a
  check; a bit flipped in a node's engine is named after it; a member dead for the whole run delays the first window
  by the wait for it; a cut-off longer than memory is made up from the log, every node voids the same windows of the
  member that gave two summaries and no honest peer is blamed, and `no-old-search` fails check (n); a crash and
  restart is one restart and the node adopts again; a member that signs two summaries is voided by the three others
  and `first-summary-wins` fails check (i); a flood leaves a healthy log and what it holds of the member within the
  budgets. The trace hash of one plan is pinned and the same on x86-64 and arm64. Two plans run in every pull request
  and the rest in the after-land workflow. Tests: `tests/real_sim.rs`.
- **OA-NOD-035** A node keeps the snapshots of the newest 8 windows and, behind them, those of the windows whose
  number is a multiple of a step that doubles each time the age doubles (2 from 8 windows back, 4 from 16, 8 from 32),
  and the newest one at or before the memory's edge, so a node does not hold a copy of the lane for each window. A
  revision goes back to the newest snapshot at or before the first window whose set changes and adopts every window
  from there again; the windows between are held in memory or come from the log. The snapshot it went back to
  stays, whatever its age, while the oldest window in memory needs it. The replay rate of OA-NOD-023 is
  paid on the windows really adopted again. Revising from each of 64 windows in turn gives the checkpoints of a lane
  that replays from the start. Tests: `tests/machine.rs`. What it keeps behind the memory is OA-NOD-038.
- **OA-NOD-036** The after-land workflow runs the simulation of the toy engine in four shards of 3,200 seeds and of
  the real engine for as many seeds as fit in 20 minutes, each from `github.run_number * 100000`, and a failing seed
  prints the seed and the command that replays it; a job beside the checkpoints one runs the pinned plan of
  OA-NOD-034 on x86-64 and arm64. Tests: `.github/workflows/after-land.yml`.
- **OA-NOD-037** A node keeps an index of its log, built as each frame is written and again at a start: for each block
  of `keep_windows` windows counted from the first window, the byte ranges of the whole frames of its windows
  (neighbouring ranges joined), and the `TAG_CLAIM` frames apart, by window. `Action::ReadLog { offset, len }` asks for a
  range and `Event::LogRead { offset, bytes }` answers it. A session of a read holds at most `SESSION_BLOCKS` (4) blocks, reads
  at most `SESSION_READS` (44) in its `DEEP_TICKS`, a block giving way to another only after `SESSION_STAY` ticks
  (OA-NOD-023), and drops them when it ends; a replay holds the blocks it is about to adopt, at most
  `REPLAY_BLOCKS` (2), and drops those it passed, also one still on its way (it can pass a block that a session
  holds); of two frames of one union in the log the later by position wins. A
  range that comes short, long, cut or failing its check is `Phase::Damaged`, as at the start. A window of a block
  held counts as held (`holds`), so what asks about it is answered and not sent to read again. What a node holds of its
  log at once, and reads in a run, is bounded by check (p) (OA-NOD-020). Before, one read held the whole log for 60
  ticks: on the regional engine 1.88 to 2.37 MB at 10.6 to 13.8 ms for the log of 5 minutes (measured before the
  change; the same measure after it is not made, only the toy's below). Measured in the toy, a log of 3.4 MB: at most
  545,800 bytes held for a session and 296,080 for a replay. Tests: `tests/machine.rs`, `tests/sim.rs`.
- **OA-NOD-038** Behind the windows it keeps in memory, a node keeps one snapshot for each doubling of the age: for a
  window `age` windows before the next to adopt, `age` at least `keep`, the snapshot of windows whose number is a
  multiple of the larger of the step of OA-NOD-035 and the largest power of two not above `age` (`snap_kept`). A day
  of 17,280 windows with 64 kept leaves 29 of them behind the memory (windows 0, 8,192, 12,288, 14,336, 15,360,
  16,384, 16,896, 17,024 and 17,152 among them) beside the start of the lane: 30 copies. With the 17.7 MB of a copy of
  the regional engine (OA-NOD-035, measured) that is about 531 MB, and one for every window would be about 306 GB (17,280
  times 17.7 MB): both are arithmetic from the count, not a measure of a day. A replay starts from the newest of them
  at or before the first changed window, and so is never longer than the age asked for. Tests: `tests/machine.rs`.
- **OA-NOD-039** A cut-off of 736 windows (3,680 s, from 20 s to 3,700 s) between node 1 and nodes 0 and 2, with
  64 windows kept and a member that gives two summaries of each window until it ends, heals in slices from blocks of
  the log and ends with one record in a run of 5,000 s (993 windows) and in one of 20,000 s (3,993 windows, the
  capacity of the toy's lane of 32,768 reports at about 8 a window); every check passes. Measured in that run:
  longest replay 914 windows, 457 ticks at 2 a tick; most of the log held at once 576,544 bytes for a session and
  296,080 for a replay, with 126,060 of records waiting, of a log of 3.4 MB (12.7 MB in the longer one); bytes read
  in the run 4,354,048 at nodes 0 and 2 and 7,794,404 at node 1 (7,050,968 and 10,603,196 in the longer one: a
  session goes back to a block it let go when a proof wants it, OA-NOD-023, so it reads more than before).
  With member 3 lying for the whole run the same plan passed every check in 20,000 s and failed check (n) in 5,000 s
  before the audit of OA-NOD-040, at window index 769 (as it did at origin/main 45175a6, there at index 1,089): the nodes
  were still on their way to one record at the end. Traced: a session holds 4 blocks, 256 windows; nodes 0 and 2 revise those from blocks of
  the log in a few ticks, and node 1 replays its lane from the first window that changed to the present, 822 windows
  (411 s); it searches for nothing while it replays (a search compares its record before the replay with the peer's,
  OA-NOD-032), so the next 256 windows are found only after, and cost a replay of 915 windows, and the next one of
  449. Each step of 256 windows of a cut-off costs a replay of the rest of the lane, and the windows the liar signs
  twice after the heal, which no exchange of summaries finds (both covers hold member 3), wait for those steps too:
  at 18,600 s of the longer run the nodes were still voiding windows of 9,000 s. The audit by block digests (OA-NOD-040
  to 047) finds every window apart in one exchange, and the same plan passes in 5,000 s.
  The sweeps of seeds 24,000,000 to 24,025,599, then 25,000,000 to 25,051,199 and 26,000,000 to 26,025,599 found
  eleven faults, each now a seed of `tests/sim.rs` or a test of its own: a session read blocks in one direction only,
  so a proof for a window behind it waited for the next session (24,016,791); a search asked for the headers of more
  blocks than a session holds, and the peer could never answer (24,007,051); a replay began on the first proof of a
  burst, and a proof 4 ms later waited for a second replay (24,007,051); a search asked again three times in a tick
  and blamed an honest peer that had just found the proof itself (24,008,966); a restarted replay kept the blocks of
  the one it dropped; a revision forgot the proofs it owed of other windows; a replay begun again overran the replay
  rate in its tick (25,010,329); a summary whose reports came as its window left memory was lost (25,016,934); a
  report of the node's own spoiled by a flipped bit was asked of nobody (25,033,074); a member that wanted only a
  window memory still held was made to wait for a read it did not ask (26,016,183). Four were the checks', not the
  node's: (o) blamed a replay for the wait for a member that lists reports it does not serve (26,009,631), and took
  a revision made at once for a replay going on (18,500,157 with the regional engine, in the after-land run), and (b)
  did not count the claim of a node that revised the window just after naming (26,006,951, which fails at
  origin/main too), and counted the claim of a member the nodes had proved void as a holder of an even split
  (18,506,037, in the after-land run, which fails at origin/main too). With those fixed, seeds 26,000,000 to 26,025,599 and 27,000,000 to 27,025,599 (four processes of
  6,400 each) passed every check, and so did 48 seeds from 27,000,000 with the regional engine; 25,000,000 to
  25,051,199 passed on the build before the last three fixes. Plan 12514, which with the toy's 6 windows went back over the whole lane for a value older than memory,
  goes back to the snapshot near it (OA-NOD-038) and passes. A fifth fault of the checks' was found by seed
  19,104,341 (toy): (f) read a restarted node's matches from the last time each window was adopted, and a crash
  just after the trust took the twelfth window off the disk and had it adopted again, so the check counted 11
  matches where the node had counted 12; it now reads the adoptions of the run that began at the restart. A sixth was
  found by seed 28,042,496 (toy): (e) expected a healthy node to expose a claim of an equivocator that it had received
  31 ms before it crashed; the sync of that write was still open at the crash, which dropped it with the unsynced
  tail, so the node never held the claim and could not pass it on. The record now lists each write a crash took
  (`Record.dropped`: node, time, and for a claim the member, lane, window and hash), and (e) and (q) leave out a claim
  only when its write is on that list; a claim the crash kept stays under both
  (`a_claim_a_crash_took_off_the_disk_is_not_demanded_of_the_node_and_one_it_kept_is`). Three more were found by seeds
  28,046,513, 28,048,391 and 19,301,570 (toy): (q) took a claim that reached a healthy node after its window had left
  the node's memory, and that the node dropped as it came (no session held the block, OA-NOD-042), for one the node
  held, so it expected two healthy nodes to find an equivocation that only one of them had a claim of. The world now
  notes each first claim a node did not hold once it had handled it (`Record.refused`), and (q) leaves out a pair when
  either claim is on that list; a late claim that a session held stays under it (the L11 plan, seed 7,000,302, with
  `no-audit`).
  Tests: `tests/sim.rs`, `tests/machine.rs`.
- **OA-NOD-040** For each block of its log (`keep_windows` windows, counted from the first window) that has left memory a
  node keeps two 32-byte digests: of the inputs of its windows (the hash of the points' input hashes, in window order)
  and of the claims it holds of them (the hash of one entry for each tagged claim in its log, in window, member and
  lane order, the node's own final claim counting as its own). That is `64 * blocks` bytes: a day of 17,280 windows with
  64 kept is 270 blocks and 17,280 bytes (`BLOCK_DIGEST_BYTES`, `AUDIT_BLOCKS`). A node keeps the digests and the late sets of the last
  `DIGEST_KEEP_BLOCKS` (7 * 270 = 1,890) blocks, 120,960 bytes, and lets go of older ones as blocks are made; a peer
  asked for older ones answers from the oldest it holds, and the asker leaves the blocks before it as nothing found
  and goes on without a wait. A claim taken in for a window already counted is kept in a set apart (at most
  `LATE_CLAIMS_MAX`, 4,096 held, given back as blocks are let go) and folded in as the digest is asked for; a revision of a window changes the inputs digest of
  its block. Only claims written to the log are counted, so two nodes that log the same claims hold the same digest,
  and one differing claim changes the claims digest of its block and no other. Measured: 896 bytes at each node after 14 blocks in the run of 993 windows, 384 at most in 25,600 toy runs (seeds 28,000,000 to 28,025,599). Tests:
  `tests/machine.rs`, `tests/sim.rs`, `src/machine/audit.rs` (the late entries).
- **OA-NOD-041** What a node owes a peer an audit of (OA-NOD-059) it audits with the peer when the peer is heard and
  blocks of it have left memory, one audit at a time, none during a search and none while it adopts windows it
  skipped on battery, by asking for the peer's digests of at most 270 blocks. An audit the peer answered ends, whatever
  it found, and what it covered is not asked again; the next is of the blocks that left memory since. One whose peer
  stops partway through the claims (its bucket of answered bytes, OA-NOD-044, is empty) ends with the blocks before, and
  the next goes on from there, so a gap that costs more than the bucket holds is audited to its end. A peer that is
  heard and does not answer waits from `SEARCH_WAIT_TICKS` (80) ticks, doubling to an hour, and one that was not heard is
  asked nothing. A node that hears again from a peer after more than its memory (`keep_windows` windows, and at least
  `SILENT_TICKS`), or that restarts, audits also the blocks from the window it was at when it last heard the peer (less
  two) to the one it is at now, whether it is owed that or not: windows still in memory at the end of the silence are
  compared since, and nothing is said of this audit but its end. A
  block the audit cannot cover is passed over, and the blocks after it are audited: one of which the
  peer says that it takes more bytes than a full bucket (`ClaimsTooLarge`), at once; one of which it says nothing,
  when it still does not answer after a wait in which an empty bucket fills
  (`ANSWER_FILL_TICKS`, 512); and each one before the block its answer of digests begins at, or whose digests the node
  itself no longer keeps. It stays owed, and the node says so (OA-NOD-057); it is asked for again when the
  node is started again, until it is older than the digests kept (OA-NOD-059). `Notice::Audit` says each audit that ended.
  Known limit: a peer that names its claims of the first block an audit looks into and never gives one that is asked
  for is not passed over. It is asked again, up to once an hour, until the debt is older than the digests kept, and the
  blocks after that one are not audited with it meanwhile; the node says the audit is owed all that time.
  Tests: `tests/machine.rs`, `tests/power.rs`.
- **OA-NOD-042** For each block whose claims digest differs the node asks for the heads of the claims the peer's log
  holds of it (member, lane, window, hash, tag and cover), one block an ask, and reads its own the same way. Where one
  member has two claims of one window with equal covers or covers that cross, it asks for the whole claim and checks its
  tag, shape and hash: the two are the proof that the member equivocated, and the node says `Notice::Equivocation`, writes
  the second claim to its log and does not pass it on (peers refuse a claim of a window older than their memory). Heads
  for a block that was not asked, or a claim that was not asked for, are left. Tests: `tests/machine.rs`.
- **OA-NOD-043** For each block whose inputs digest differs, and for the blocks of the gap that have not left memory,
  the node hands the windows to the search at its scan step (`Probe`, then `HeadsAsk`, one block an ask) with no limit of
  1,024 and 256 windows. All the differing windows are asked, block by block, before a replay begins, so one revision
  and one replay take all the proofs: a replay does not begin while the audit has blocks of the inputs asked of a peer
  that answered within `SEARCH_STEP_TICKS`, nor, with proofs owed in more than one older block, while a peer is to be
  audited. It waits `AUDIT_HOLD_TICKS` (10) at most, counted from when it could have begun and not from the last answer,
  and it begins before the session of the log that holds its oldest late window ends; what the audit finds after that is
  taken in by another replay. A window owed a proof waits as long, from when it is owed, before its block is read ahead of
  what the audit wants. Counted from the last answer, a member that took nine ticks for each held a replay 180 ticks over
  39 windows. A wait that outlasted the session cost a node the 20 ticks of `DEEP_COOLDOWN` and a second replay (seed
  26,702,339). An audit whose peer has not answered for `SEARCH_RESEND_TICKS` (3) stands still while a search goes on, and then goes on where it was. One whose next headers are in the log only
  while the node does not read its log for the peer is given up and begins again when that wait is over, 80 ticks later at
  least and doubling, as a search is put off (OA-NOD-032). Tests: `tests/machine.rs` (`the_windows_of_a_block_whose_inputs_differ_go_to_the_search_and_one_revision_takes_all_the_proofs`), `tests/sim.rs`.
- **OA-NOD-044** A peer answers digests from memory and the heads of a block by a read of the claim frames of its log, one
  block a read, kept for 10 ticks for the ask of a whole claim, each answer paid from the asker's bucket of answered
  bytes (`ANSWER_BURST_BYTES`), so an audit costs the peer what a search does. Bytes of an ask for digests 16, of an
  ask for heads 8, for a claim 42; a digest 64; a head 50 and 4 for its cover and 20 for each of its runs. Measured:
  in the run of 993 windows the nodes audited 3, 4, 3 and 0 times, sent 17,592, 41,928, 17,072 and 0 bytes and took in 505,748, 1,301,808, 507,372 and 0 (with member 3 giving two summaries to the end of the run: 22,704, 38,912, 20,680 and 0 sent, 510,472, 1,355,966, 474,992 and 0 taken in); in 25,600 toy runs a node sent 72,536 bytes at most in a run and took in 411,930.
  Known limit: a block whose heads take more than a full bucket (1,048,576 bytes) is never answered: the peer says so
  (`ClaimsTooLarge`), and the block is passed over and stays owed (OA-NOD-041). A member signs its claim of a window again
  each time its cover grows, so the blocks adopted while a long gap heals cost the most: with four members 1,266,496
  bytes after a cut-off of two hours and 828,044 after two hours on battery, against 18,944 for a quiet block. Tests: `tests/machine.rs`,
  `tests/sim.rs`.
- **OA-NOD-045** A search that a difference of records started with a peer that an audit covers (one due or going on)
  is not started, and an audit does not begin during a search. A search with another peer waits for an audit only while
  the peer of the audit answers each question within `SEARCH_RESEND_TICKS` (3); then the audit stands still until the
  search is over, and the time is not held against its peer. Limit: an answer that comes during the search is dropped
  and asked for again, so an audit whose peer takes seven ticks or more for an answer may be given up and begin again. Before, a search waited for as long as the
  peer of an audit answered within `SEARCH_STEP_TICKS` (10), so a member that took nine ticks for each answer kept a
  node from finding a difference with every other for nine ticks a block audited (184 ticks in the machine test, 20
  blocks), and two healthy nodes that knew from 154 s that their records differed looked for it at 172 s (seed 31,351,111); a replay does not begin while an audit has blocks of the
  inputs asked of a peer that answers (`audit_holds`), for `AUDIT_HOLD_TICKS` at most (OA-NOD-043), and an audit waiting
  for a peer's log read does not hold the node more than `SEARCH_STEP_TICKS` after the last answer. Tests: `tests/machine.rs`.
- **OA-NOD-046** An equivocation made while two healthy nodes were cut off from each other for longer than their memory and then healed (the logs
  they hold are what is audited; a cut-off that lasts to the end of the run is not covered) is said by a healthy node within `audit_bound_ms(keep, gap)` of two of them being able to talk for
  10 s after the claims left their memory: the 10 s, the wait for the block of the claims to leave memory (`keep`
  windows), one ask for digests (`SEARCH_STEP_TICKS` and three ticks), eight ticks (`AUDIT_BLOCK_TICKS`) for each block
  of the gap (the ask for heads, the peer's read and answer, the node's own read, the ask for the claim and its answer)
  and a second for the clocks. Check (q) holds every run to it, and the planted bug `no-audit` fails it. Measured:
  the plan of the L11 test (seed 7000302) is said 24,049 ms after the two can talk, the bound being 78,000 ms; in 25,600 toy runs check (q) failed none. Tests: `tests/sim.rs`.
- **OA-NOD-047** The cut-off of OA-NOD-039 with member 3 giving two summaries of every window to the end of the run and
  not only to the heal ends with one record at the three healthy nodes in a run of 5,000 s (993 windows) and passes
  every check; it failed check (n) there before the audit. Measured: nodes 0 to 3 replayed 0, 2, 0 and 0 times (the longest replay 829 windows) in the run to the heal, and 0, 56, 0 and 0 times (the longest 832 windows, most of the 56 of one window) with the lie to the end of the run. Tests: `tests/sim.rs`.

- **OA-NOD-048** The host's power is an input of the node (`Event::Power`), written to the log when mains is lost or
  returns. `Event::Start` carries the host's power at that moment, since a change made while the node was down reaches
  nobody: a node started on mains from a log that says battery rejoins and writes the change. The node says
  `Notice::Standalone` with the reason when it begins and `Notice::Rejoined` when it ends. Tests: `tests/power.rs`.
- **OA-NOD-049** On battery the node takes every feed batch in its live lane as on mains, and its comparison lane takes
  no step: it freezes, adopts and revises nothing. Tests: `tests/power.rs`.
- **OA-NOD-050** On battery the node sends nothing; a message that comes is counted and dropped. A peer sees a silent
  member. Tests: `tests/power.rs`.
- **OA-NOD-051** When mains returns, what the node owed its peers goes out in the order of the windows, and the windows
  its comparison lane skipped are adopted at the replay rate of its engine, shared with a revision, and published in
  order, also after a restart partway. The catch-up ends where the backlog really ends, also as it grows. No node adopts
  more windows for one event than that rate, the newest among them, whatever made it late. One with three or more
  windows ready after it is taken at the rate a tick, shared with a revision, and at a node that has shed work every
  window counts to the tick's. A member not heard since the return is waited for once. The owed list is held in memory only. Tests: `tests/power.rs`.
- **OA-NOD-052** A late live frame (`Event::LateFrame`) holds the comparison lane's step back through the next tick;
  the first is logged, so that a restart keeps the replay rate. The windows held are adopted afterwards at the replay
  rate. Tests: `tests/power.rs`.
- **OA-NOD-053** The simulator has a power fault (from a time to a time, or to the end of the run) and a late-frame
  fault. Seeded plans make neither; `--battery N:FROM:TO` and `--late N:FROM:TO` add them. Tests: `tests/sim_power.rs`.
- **OA-NOD-054** Check (s): a node on battery sends nothing and adopts nothing, and every window it skipped is adopted
  (also where fewer than two nodes are healthy) and published in order within the bound of check (n) after the return,
  and every window held by late frames is adopted within that bound of their end. Checks (g) and (h) excuse a late
  adoption only of a window ready before such a span ended and not yet overdue (`CUT_OFF_LAG_MS`) when it began;
  check (o) counts from the adoption of the window before, whichever it is, where that is later. A node the plan has on battery is
  not recorded as given what reaches it, whatever it says of itself; late frames also owe publication within the
  bound; in every run no node adopts more windows for one event than the replay rate, nor, once it has shed work, from
  one tick to the next, as the simulator counts them; for every window skipped on battery each healthy
  peer in reach gave its checkpoint, or an audit with it covered the window, within the bounds of checks (n) and (q) and the time the peer's bucket of answered bytes takes
  to earn what a full one does not pay for (OA-NOD-044, `answers_wait_ms`, from the peer's log); and check (t)
  requires that no summary lacks a report the node's log held of the window when it was signed, or lists one measured
  more than 5 s ahead of its cutoff, and works that out from the batches itself.
  Tests: `tests/sim_power.rs`, `tests/real_sim.rs`.
- **OA-NOD-055** A seed run without the power faults has the trace hash it had, but for a seed in which a node was late
  for another reason and the replay rate now bounds it (OA-NOD-051), one in which a node says how its comparison stands
  (OA-NOD-057), and one in which a window left memory not compared, which is now audited (OA-NOD-059); and late frames hold the comparison step without
  the node being named. Tests: `tests/sim_power.rs`, `tests/real_sim.rs`.
- **OA-NOD-056** A node never signs a summary of a window it dropped a report of. The comparison lane holds 64 windows;
  the reports of a later one are read back from the node's log, at most the replay rate of windows in a tick, before
  the window is frozen, less those measured more than 5 s ahead of their cutoff, which the lane never takes. A log that
  does not give them back whole ends the comparison and nothing else: the node says `Notice::NotCompared` with the whole
  range, from the first window not compared with every peer to the last ready, and is standalone until it is started again,
  its live lane, feed log and live checkpoints going on. Tests: `tests/real.rs`, `tests/power.rs`, `tests/sim_power.rs`, `tests/real_sim.rs`.
- **OA-NOD-057** How the comparison stands after a backlog is a stated condition. `Notice::CatchingUp` with the number of
  windows when it begins, also at a restart partway. When the last is adopted `Notice::CaughtUp`, only if every member
  the node needs was heard (within `SILENT_TICKS`, and since the return), no audit is owed, and the node holds one record
  with each: every window in memory but the newest three was adopted with the reports of every member it needs (or a
  proof against it), each peer's checkpoint of it is made of the same reports as the node's, in that window and all
  before it, so that the states in them were looked at, no reports or proofs wait to be taken into a window already
  adopted, and no replay is going on. Else `Notice::Owed` with the members not heard and, for each peer an audit is
  owed with, from which window (with the date) and whether the audit had to pass over a part; and, when neither is open
  and it has lasted for `SILENT_TICKS`, the peers the node is not on the same reports as and since which window (a peer
  whose reports or whose checkpoint of the same reports do not come); once each time that changes, also
  without a backlog, until `CaughtUp`. `Notice::NeverCompared` when an audit owed is closed (OA-NOD-059). `Notice::Stopped` with the window the node is at when late frames have held it so
  long that it takes in nothing more of the newest windows (twice the windows it keeps and two). `Notice::NotCompared`
  when a backlog cannot be adopted. These, `Notice::Without`, the phases, and standalone with its reason have words for
  the facility (`Notice::condition`); those of a log that could not be read back say that a node whose log is damaged may
  not start again, live lane and all. Tests: `tests/power.rs`, `tests/machine.rs`, `tests/sim_power.rs`.
- **OA-NOD-058** What the node owed goes out at most 8 of each kind at the return and in each tick after it, in the
  order of the windows; a new checkpoint goes behind those of its lane still owed. Tests: `tests/power.rs`.
- **OA-NOD-059** A window that leaves memory without the node having held a peer's own comparison checkpoint of it is owed
  an audit with that peer, if the peer was a member for it, whatever the cause: battery, a second loss, a silence, a
  cut link, late frames, a restart. It is decided where windows leave memory and nowhere else. For each peer the node
  keeps the first window owed (and the two before it, `AUDIT_SLACK_WINDOWS`), and only an audit that covered the windows
  from there on moves it. Each block passed over stays owed by itself, so the first window owed is never past one that no
  audit covered. An audit that can never be made has an end: with a member removed, once the last window it was needed
  for has left memory, and of blocks older than the digests a node keeps (`DIGEST_KEEP_BLOCKS`, seven days), when all
  that is owed the peer is that old, or a day of it at a time when it goes on. It is then said once from when to when the
  two were never compared, and why (`Notice::NeverCompared`), written to the log with that reason (tag 11), and owed no
  more. The log holds what is owed (tag 10: whether windows are being skipped, the window up to which it was
  decided, and the first window owed each peer; the whole state at each change, the last record counting), and a start
  decides the windows after that again from the checkpoints in its log. Check (u) works out from the messages of every
  run of the simulator which windows were compared with whom and which blocks were answered for in an audit: at the end
  each window that left a healthy node's memory was compared with each member, or audited, or is owed and said to be, or
  was said never to be compared for a reason that holds; and no node said it caught up before all of them were, with
  every window in memory but the newest compared on the same reports.
  Faults found with the toy engine and 6 windows kept:
  (A, cured by OA-NOD-032's kept headers) two honest nodes ended with different records (checks (m), (i) and (n)) when one member floods, two crash and one
  of those loses 407 of 1,000 messages for 36 s, with no loss of power and no late frame: seed 21006502 without its
  faults 5 and 6, at 4 of the 201 times tried for the crash of the third node, from 58.6 to 78.6 s, and at 7 over the
  builds tried. A read of the log made in the loss brought nothing, each of the two then did not read for the other for
  140 s, and the search for a window that had left memory waited for that. All 201 times pass now
  (`tests/sim/events.rs` has the seven);
  (D, cured by the same) beside a member that gives two summaries of every window and waits for claims of windows it
  lacks (seed 37009319 without its faults 0, 2, 3, 4, 5, 6, 9 and 11), two healthy nodes ended with different
  checkpoints (check (i)) with the feeds of 89 of the 600 seeds after it while no header was kept, and of none with
  them (the same file has five);
  (B, the four causes of the 20 closed, one run open for a fifth, to be closed before a node serves anyone) 20 of
  29 runs that failed among 1,500 with battery from 40 to 100 s and late frames from 103 to 170 s at node 1, none of
  them for the cause of A; 1 fails now. (a), 5, a fault of the machine, cured (OA-NOD-032): the node back from battery was
  handed proofs against a member for windows in its memory that it had adopted with the member, could not go back
  over them while its frames were late, searched with a healthy peer with the record it knew to be wrong, was
  answered with the proofs it held and said the peer's record was not what its summaries make (`Notice::Record`); a
  node that holds such a proof begins no search. 15 failed after it. (f), 9, a bound never derived for a node held
  back: the node, which also crashed and restarted, adopts what it skipped from 170 s, matches nothing of the
  windows its peers no longer hold, and has 8 to 11 of its 12 matches when the feed ends at 220 s; check (f) gave it
  80 s from the restart and gives it 80 s from the adoption of the last window skipped (OA-NOD-020). 8 failed after
  it. (o), 5, a bound never derived for a node that is behind: check (o) took a window to be in hand when it was
  ready, and the node has it in hand when it comes to it (OA-NOD-020); what held the windows was the wait for a member
  that floods, whose budget the catch-up had emptied (OA-NOD-028), and no work of the catch-up. 3 failed after it.
  (i), 3 (seeds 803, 967 and 976; the first and the last were counted under (f), which they failed as well):
  healthy nodes held different members of windows older than memory when the run ended at 250 s. In 803 and 976, a
  fault of the machine, cured (OA-NOD-023): the peers read their logs at 105 s for the node whose frames were late,
  asked it nothing, since it adopts nothing and no claim of it showed the windows, held it to the wait of a read that
  brought nothing, and took its summaries from 245 s; they ask it while they hold the block and have them 1 to 2 s
  after the read. In 967, a bound never derived: the summary of the node (which lies, with partial reports) for a
  window that had left its peers' memory 40 ms before was neither kept nor read for (`DEEP_MARGIN`), and check (i)
  gave the nodes their time from that arrival; it gives it from when a node holds the summary (OA-NOD-020). The
  nodes of this run hold the summary from 201 s and one record at 247 s, 3 s before its end, so the run passes
  without that time as well. 1 fails after it, seed 1275, for a cause that is none of the four and is open: a member floods, the catch-up empties its
  budget at node 1 (OA-NOD-028), and while window 35 is in the node's memory, from 195 to 217 s, the member's summary
  of it (61 reports, the largest it gave) is offered every tick and refused every tick, because the bucket gains a
  fifth of a full summary a tick and the member's smaller summaries of the windows after it take what is there
  first. The nodes hold different members of the window (checks (m) and (i)) until it has left memory and the log is
  read for it, and hold one record at 264 s in the run gone on with. The seed passed before the peers asked; the
  questions charge nothing at node 1 (its bucket for old windows stays full), and what they change in this run is
  not established.
  Tests: `tests/power.rs`, `tests/sim_power.rs`, `tests/sim/events.rs`, `tests/machine/search_held.rs`,
  `tests/machine/summaries.rs`, `tests/check_settle.rs`.
- **OA-NOD-060** A window adopted while the node catches up names as missing only members not heard since its return.
  Tests: `tests/power.rs`.

## The node as a program (tools/oa-node)

`oa-node run FILE` is the state machine and the regional engine with a real disk and a real clock, on a recording. It is
a test program: nothing is signed, its links are Unix sockets on one machine, and no controller sees what it writes.

- **OA-NOD-061** A node takes its settings from the one file it is given, and refuses a file with a setting that is
  unknown, missing, given twice or out of its range, naming it. The network is off unless the file says it is on. Off, the
  node opens no socket, says NODE NETWORK OFF in each status line, and does not say that its results count with
  peers, though its file may name them. On, it has a link to each peer the file names and to no other, and either makes
  the socket for it, in its own folder that only its user can open, or connects to the path given. No setting names a
  network address, and a file that says on and names no peer is refused.
  Tests: `tests/parts.rs`, `tests/program.rs`.
- **OA-NOD-062** Recorded traffic is never presented as the traffic of now. Each line of standard output begins with TEST
  NETWORK, NOTHING IS SIGNED, then RECORDED TRAFFIC OF the date and time in the recording and NOT LIVE, and says when the
  recording has not begun, has ended, or is played faster than it was recorded. The time zero and the rate change that
  time and no word of it, and no setting takes the words away. The date is of the receipt times in the recording, never of
  the computer's clock, which is read once, at the start; a change of it later moves nothing.
  Tests: `tests/parts.rs`, `tests/program.rs`.
- **OA-NOD-063** What a node publishes is on its disk first, and its step never waits for the disk. The log is synced
  before the marks that speak of it are written. **Full, or failing:** the node says THE DISK FAILED with the reason and
  stops, with status 1, at the first write or sync that fails; it does not try that one again. The part of a record that a
  failed write left is cut off at the next start, and with room again the node goes on from there. **Hanging:** the node goes
  on computing and publishes nothing; after 10 s it says THE DISK DOES NOT ANSWER, and later that it answers again. With more
  than 64 MiB waiting (`MAX_WAITING`, about half an hour) it says THE DISK DOES NOT KEEP UP and stops. A program whose disk
  call never returns cannot be ended by the system before the call does; it is stopped for its peers and publishes nothing.
  Tests: `tests/parts.rs`, `tests/program.rs`.
- **OA-NOD-064** A node that is killed goes on from its folder: the records it had written whole stay as they were, new ones
  follow, and it says how many of the checkpoints it had written out it made again with the same bytes, and how many not.
  The folder says whose it is, and is refused for another member, network or first window, while another program has
  it, without its log, or with a log over 1 GiB. A member that lost its log must not join again under its number: it would
  give second summaries for old windows and be void for them.
  Limit: a start replays the log from the first window. A start from a saved state at a checkpoint is not built, and the
  setting that is to ask for it is refused by name.
  Tests: `tests/program.rs`, `tests/parts.rs`.
- **OA-NOD-065** Where a signature will be there is a mark: the first 8 bytes of a SHA-256 over the member and the bytes,
  with no key. It tells a damaged message and a mix-up of members. It does not show who made it, and no text calls it a signature.
  Tests: `tests/parts.rs`.
- **OA-NOD-066** A message between nodes is its length, its kind and its fields, and is taken only when its bytes are one
  message from the first to the last: one cut short, with bytes left, or of a kind, member or lane that does not exist is
  none. A list takes memory as its bytes are read, never by the length it claims. A link begins with a hello that has the
  network, the version, the member, how many members there are and the first window, and one that says anything else is
  closed. Who a message is from is the socket it came on. That shows nothing about who opened the socket (OA-NOD-065):
  whoever can open it speaks for that member.
  Tests: `tests/wire.rs`, `tests/network.rs`.
- **OA-NOD-067** The node's step never waits for a peer. Each peer has a queue of its own each way, and its own threads. To
  it: 8 MiB wait at most (`OUT_MAX`), then the oldest message goes; what is for a peer that is not connected is not
  sent; both are counted in the status line, and the state machine asks again for what it lacks. The node's own words go
  first. The summaries it passes on of other members come after them, a member's in turn, one that waits already not
  again, and at most half of what the peer reads: a member may sign a summary of 1 MiB for each window, and the
  others pass it on (OA-NOD-070). From it: 1 MiB is read for
  each second of the recording (`IN_RATE`) and 4 MiB wait (`IN_MAX`). The disk, the timer and the feed go before any peer, and then one message
  of each peer in turn. A connection is closed, and the reason said, when the peer sends what is no message or one over
  1 MiB and 64 KiB (`MAX_FRAME`), stops inside a message for 5 s, or takes nothing for 5 s (`STALL`). The next one is
  taken after 1 s, twice as long each time to 30 s, and after 1 s again when one lasted 30 s. The status line has the longest
  step.
  Tests: `tests/network.rs`.
- **OA-NOD-068** Two nodes on the same recording end with the same checkpoint of every window, past a cut-off, past the
  death and new start of one, and beside members that flood, hang and send what is no message. What the state machine
  finds of a member (a wrong result, two different summaries) is said, with the member, the lane and the window.
  Limit: a node that was started again is trusted after matches with two peers that agree (`AGREEING_PEERS`), so in a
  network of two it never is, and says so.
  Tests: `tests/network.rs`.
- **OA-NOD-069** A member that comes to a network that has run for a while (`start = join`, with the network on and no log)
  takes the reports and summaries of every window from its peers, computes each window itself from the first, and is not
  trusted until 12 of its checkpoints in a row matched two peers that agree. It has every window its peers have. It says
  at its start that it replays from the first window.
  Limit: it does not start at a checkpoint. The longer the network has run, the longer it takes and the more its peers read
  of their logs. A start from a saved state at a checkpoint is not built.
  Tests: `tests/sim_join.rs`, `tests/network.rs`.
- **OA-NOD-070** A node asks each second for the summaries of the windows it lacks a member in, and says what it holds: the
  input hash of each member's summary, or that it has the proof against the member. The answer has what the asker does not
  say it holds: another summary of the same member, one it lacks, or the proof. So two nodes that hold the same send each
  other no summary again, however long a member's reports stay away (a member may sign 32,768 leaves, 1 MiB, for a window
  and never give them), and two that hold different ones still find it. A peer is answered about a window once a tick and
  about 18 windows at most, which is what a node asks in one, so one that says it holds nothing gets no more.
  Tests: `tests/machine/summaries.rs`, `tests/wire.rs`.
