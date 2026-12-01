# Security lessons from Bitcoin Core

Bitcoin Core has run for sixteen years as open software that anyone may attack, with real money
at stake. This document takes its defences one mechanism at a time:
- what the mechanism does, with its parameters;
- the attack or bug that forced it;
- what it still does not stop;
- the decision OpenATCA takes from it.

The decisions are numbered BC-01 to BC-34 and listed at the end with their status.

Facts are from Bitcoin Core's source, pull requests, release notes, BIPs, security advisories and
the attack papers, read in December 2026; the sources are listed at the end. Constants are from
the master branch of that date and change between releases.

## 1. The threat models differ, and where they meet

Bitcoin admits anyone. Its peers are presumed hostile, and it decides which chain is valid
without trusting anyone. OpenATCA's facility nodes are known and keyed (NODE_NETWORK.md
section 2), so Bitcoin's defences against unknown peers do not transfer to node membership.

They do transfer in two places:

- **Surveillance inputs are Bitcoin's peers.** ADS-B is unauthenticated, anyone can transmit it,
  and one transmitter can impersonate many aircraft. Bitcoin's peer-to-peer defences map almost
  one for one onto receivers and sensors.
- **A keyed node can still be compromised.** The node network must hold when one member lies.
  Bitcoin's rule that every node verifies for itself is the model for that (section 3).

The software supply chain and code assurance (sections 4 and 5) transfer directly.

## 2. Hostile inputs

### 2.1 Bounded, keyed placement per source group

The address manager keeps two tables:
- **tried:** 256 buckets of 64 entries, holding addresses the node has connected to;
- **new:** 1,024 buckets of 64 entries, holding addresses only heard of.

The bucket and slot of an address come from a hash keyed by a secret random value (`nKey`), so an
attacker cannot aim at a slot:
- all addresses of one /16 group share at most 8 tried buckets;
- all addresses learned from one source group share at most 64 new buckets.

An attacker with many addresses in a few groups can therefore fill only a small, unpredictable
part of the tables.

The eclipse attack paper (Heilman et al., USENIX Security 2015) forced this design. It isolated a
node with 4,600 bots, or with 8,192 addresses from 32 /24 blocks, with at least 85 %
probability. Bitcoin Core 0.10.1 adopted the paper's countermeasures 1, 2 and 6: deterministic
placement, an even choice between tables, and four times as many buckets.

It does not stop an attacker spread over many groups, and a /16 is a weak proxy for "independent"
(section 2.4).

**BC-01.** Track capacity is reserved per independent source group, meaning a receiver operator
or a sensor. A flood from one group can fill only its own share and never evicts a track that
another group confirms. Today the tables are bounded with counted overflow, but the reserve is per
table, not per group, so one receiver's ghost flood (DS-11) can fill the whole table.

### 2.2 An incumbent that still works is not displaced

Test-before-evict was merged in PR #9037, in 2018. When an address earns a place in an occupied
tried slot, the move is deferred, at most 10 at a time. The incumbent is then probed:
- if it succeeded within the last 4 hours, it stays;
- if it fails, it is replaced.

**BC-02.** A newcomer never takes a confirmed track's place on assertion alone. This already
holds for large moves: an unconfirmed move must be confirmed by later reports, or it is rolled
back (OA-TRK-348). It must also hold for identity. A new transmission that claims an address an
established track already holds is handled as an unconfirmed claim, and is never a silent
takeover of that track.

### 2.3 Restarts must not reset trust

Anchors arrived in PR #17428, in 0.21.0. A node keeps its two block-relay-only peers in
`anchors.dat` and reconnects to them first after a restart. The release notes say this "prevents
an attacker from using node restarts to trigger a complete change in peers."

Bitcoin Core writes the anchors only on a clean shutdown, so a crash loses them.

**BC-03.** A restart, clean or not, resumes with the source set and peer set the node had before.
They are kept durably as part of the recorded state, not only on a clean shutdown. A crash must
not open a window in which an attacker's sources are the only ones the node hears.

### 2.4 Diversity measured by real independence

Bitcoin Core's diversity rules:
- **One outbound connection per network group.**
- **An extra connection every 5 minutes** to any reachable network (IPv4, IPv6, Tor, I2P,
  CJDNS) that has no connection yet (PR #27213).
- **Optional grouping by autonomous system instead of /16 (ASMap, PR #16702, 0.20.0).** It
  answers the Erebus attack (Tran et al., IEEE S&P 2020): a large network operator can sit on the
  path of a node's connections without any routing manipulation, so /16 diversity means little
  against it.
- **A map embedded for the first time in release 31.0.** It is still off by default: users must
  set `-asmap`.

The lesson is that diversity counted by the wrong measure gives false comfort, and that the
correct measure has to be shipped switched on.

**BC-04.** OpenATCA counts the independent source groups supporting each track, by operator and
sensor, not by address. The count is part of the track's evidence. The list of groups is signed
adaptation data and is on by default. A position supported by one group only is not cross-checked,
and the display says so. This is the base of the spoofing defence in DS-10.

### 2.5 Shed load by evidence of useful work

When inbound slots are full, `SelectNodeToEvict` protects peers by categories that cost an
attacker real work or time:
- distinct keyed network groups;
- lowest ping;
- most recent novel transactions;
- most recent novel blocks;
- block-relay-only peers;
- half of the rest by connection age, of which up to a quarter goes to Tor, I2P, CJDNS and
  localhost peers, which would otherwise always lose on ping.

Of what is left, it evicts the newest peer from the largest network group.

**BC-05.** The load-shedding order (DS-19) protects first:
- the only source of any aircraft;
- sources that recently supplied confirmed information no other source had;
- one source from each independent group.

It sheds first from the most redundant group. An attacker cannot win capacity by being
numerous.

### 2.6 Misbehaviour is acted on at once

Two changes ended score-based banning:
- **PR #19219 (0.20.1)** replaced bans with "discouragement". A discouraged peer may still
  connect, but it is evicted first, never chosen for outbound connections and never relayed.
- **PR #29575 (2024)** made any misbehaviour discourage at once, because every increment had
  become the maximum and the score had no further meaning.

Discouraged addresses sit in a rolling Bloom filter of 50,000 to 75,000 entries. The filter is
not saved to disk.

**BC-06.** A source that sends data invalid by protocol, or a node whose checkpoint is
inconsistent, is set aside at once. There is no accumulating score. It stays observed and
counted, and it is never dropped silently (RULESET S2).

Unlike Bitcoin's filter, the isolation is recorded in the audit log and survives a restart.

### 2.7 Rate limits from measured honest rates

Address gossip is limited by a token bucket per peer:
- the refill rate is 0.1 addresses per second, with bursts of up to 1,000;
- the bucket is topped up after the node's own `getaddr` request.

PR #22387 measured honest peers at 0.005 to 0.025 per second and set the limit well above that.

Other bounds per peer:
- **Messages:** at most 4 MB each.
- **Receive buffer:** reading stops at 5 MB queued.
- **Send buffer:** sending pauses at 1 MB.
- **`inv`:** at most 50,000 entries.
- **`getdata`:** a pending request queue stops further reading until it drains. This came from
  INVDoS (CVE-2018-17145): one peer could exhaust a node's memory with `inv` floods, and the bug
  was fixed covertly in 2018 and disclosed in 2020.

Bitcoin Core's own documents name the gap: every one of these limits is per peer, and many
peers multiply the cost.

**BC-07.** Every input path has a rate limit per source, set from measured honest rates with a
stated margin. Behind it sits a global limit that does not grow with the number of sources.
Today every input has a stated work bound (INTERFACES IF-R1). The rate limit per source and the
global limit are to be added and tested against DS-11 and DS-19.

### 2.8 Commit no memory to an unproven claim

Headers presync came in PR #25717, release 24.0. A chain of headers with less work than the
minimum used to cost memory before it proved anything.

Now the node runs two passes:
1. **Presync.** It keeps only 1 salted bit for every 649th header, starting at a random offset.
2. **Redownload.** When the claimed work reaches the minimum, it downloads the headers again and
   checks each against the stored bits. It keeps headers only after that.

The design target allows an attacker with 6 Gbit/s to add at most 0.2 headers of permanent
memory per 10-minute block interval. Checkpoints were removed in PR #31649 (30.0) because
presync made them unnecessary.

**BC-08.** A track that one source claims and no second report confirms holds minimal state.
It lives in a separate bounded pool, and it takes no confirmed-track capacity until it is
confirmed. Tentative tracks exist today. A separate pool with its own bound is to be confirmed in
code or built.

### 2.9 Requests from preferred peers, with a bounded delay

`TxRequestTracker` came in PR #19988, release 0.21.0:
- It keeps one outstanding request per transaction, and it never asks a peer twice for the same
  announcement.
- Outbound peers are preferred. Non-preferred peers wait 2 s before they are asked.
- A request expires after 60 s, and then the next peer is asked.

Its documentation bounds the delay an attacker can cause: about P/(Ph + 1) expiry periods, where
P is the number of preferred peers and Ph the number of honest ones.

**BC-09.** A node that fetches missing inputs from its peers (NODE_NETWORK section 6) asks one
peer at a time, prefers peers with independent inputs, uses a stated timeout and rotates. Its
worst-case delay under hostile peers is derived and published in the same form.

### 2.10 Encryption without authentication is not enough here

BIP324 v2 transport became the default in 27.0. It encrypts traffic and makes it look like
random bytes. By design it does not authenticate the peer, because Bitcoin has no identities to
authenticate. A man-in-the-middle present from the first byte is not stopped. Peers can compare
a session identifier out of band.

**BC-10.** Links between facility nodes are mutually authenticated with facility keys and
encrypted. The node network has identities, so the gap Bitcoin accepts is closed.

## 3. Validation, time and state

### 3.1 Never record a failure against an identity a forgery can share

CVE-2012-2459 came from Bitcoin's Merkle tree, which repeats the last hash at odd levels. A block
with a duplicated transaction therefore had the same hash as the valid block. Nodes rejected the
mutated copy, remembered the hash as invalid, and never accepted the real block.

Current code does not mark a block invalid when the failure could come from malleable bytes
(`BLOCK_MUTATED`).

**BC-11.** Quarantine and refusal are keyed to the exact bytes received, never to an identity
inside them (an aircraft address, a flight identifier, a message number). A malformed copy can
never block the genuine message. The keying of today's quarantine is to be checked against this
rule.

### 3.2 An implementation limit must never act as a rule

The March 2013 fork, BIP50, had a mundane cause. Version 0.7 used a BerkeleyDB lock count that
was too small for some large valid blocks. Version 0.8 used LevelDB and had no such limit. The
network split along versions, and it was resolved only by miners downgrading.

BIP50's lesson is that implementation limits must not act as consensus rules.

**BC-12.** Every capacity that can change an outcome is:
- stated;
- versioned in adaptation or configuration;
- identical on every node;
- counted when reached.

Node comparison treats any difference in a capacity, or in where one was reached, as a
divergence. Mixed versions are tested against each other before a rollout (BC-20).

### 3.3 A check removed for speed needs proof it was redundant

CVE-2018-17144 started with PR #9049 (0.14), which skipped a duplicate-input check in block
validation as an optimisation.
- In 0.14 a duplicate input crashed the node through an assertion.
- In 0.15 that assertion was weakened, and a duplicate spend became possible inflation.

It was reported at 14:57 UTC on 17 September 2018. A fix was public about 7 hours later, and
0.16.3 was tagged 9.5 hours after the report. The denial-of-service part was disclosed first, to
speed upgrades.

**BC-13.** A change that removes or weakens a check states:
- why the invariant still holds;
- which test fails if it does not;
- where a proof is possible, the proof.

Mutation testing with zero surviving mutants already catches a removed check that no test
notices. This rule adds the reason, so a reviewer can judge it.

### 3.4 Separate the rules every node must share from local policy

Bitcoin Core separates two kinds of rule:
- **Consensus rules** decide validity, and changing one splits the network.
- **Policy rules** (standardness) are stricter, may differ per node, and can change without a
  fork.

The mempool checks a transaction against consensus flags as well as policy flags before caching
the result. This keeps a policy bug from putting a consensus-invalid result into a cache that
block validation reuses.

**BC-14.** OpenATCA separates two classes in the same way:
- **Safety state:** tracks, alerts and their evidence. It must be identical on every node fed the
  same inputs, and it changes only by a release.
- **Local policy:** display preferences and local tuning that do not change any alert. It may
  differ per facility.

Node comparison covers safety state only. A setting that changes an alert is safety state,
however it is labelled.

### 3.5 Caches keyed by attacker data are salted and bounded

The signature cache draws a random 32-byte salt per node and is bounded at 16 MiB. The script
cache is bounded at 32 MiB.

**BC-15.** Any cache in the shell keyed by data an attacker influences uses a secret salt per
node and a stated bound. Salts never reach the core, whose state must not depend on them.

### 3.6 Trust shortcuts are pinned, reviewed and always re-verified

Bitcoin Core has two trust shortcuts:
- **assumevalid (PR #9484, 0.14)** skips only script and signature checks, and only under all of
  these conditions:
  - the block is an ancestor of a block hash pinned in the release;
  - it lies on a chain with at least the minimum work;
  - it is more than two weeks of work behind the best header.

  Everything else is still checked, and a chain without the pinned block is followed normally.
- **assumeutxo** loads a snapshot of the coin set whose hash is pinned in the release. A second
  chain state validates from the start in the background and checks the result against the same
  hash.

**BC-16.** A node rebuilt from a snapshot (NODE_NETWORK section 6) accepts it only when its hash
matches a hash in signed release or adaptation data. It serves no position until a replay from
its own verified record reaches the same state.

### 3.7 Time from peers must not steer the safety clock

Bitcoin's time rules:
- **Median of the last 11 blocks:** a block's time must be later than it.
- **Future limit:** a block may be at most 2 hours ahead of the node's clock.
- **No peer-derived clock in validation (PR #28956, 2024).** Until then that clock was adjusted
  by peers. The developers argued it gave no real protection, since time servers are as easy to
  attack, and that an accurate clock is the system's job.

CVE-2024-52912 was a network split through timestamp adjustment.

**BC-17.** OpenATCA's case differs: its inputs carry sensor time, and time is part of every
prediction. The lesson that transfers is that time agreed among inputs or peers must not move
the safety clock freely. The node takes time from several authenticated sources (NTS, as
NODE_NETWORK section 9 plans) and carries it on a local oscillator. It treats disagreement with
the feeds or peers as an alarm to investigate, not a vote to follow.

**For review:** today the replay clock steps when feeds agree (`clock_observe` in `oa-replay`, three
candidates and a vote), and the tracker's time gate does the same on the product path
(`crates/oa-track/tests/time_gate.rs`). That design is to be checked against this decision
before the node network is built on it.

### 3.8 Crash consistency by an explicit in-progress marker

Before Bitcoin Core writes the coin database, it erases its "best block" record and writes a
"head blocks" record holding the new and old tips. It then writes in batches. The last batch
removes "head blocks" and writes "best block" again.

After a crash, `ReplayBlocks` finds "head blocks" and does two things:
- it rolls back the old branch;
- it rolls forward the new one, with a function that tolerates a block already being partly
  applied.

A test option simulates a crash between batches.

**BC-18.** Every durable write of state follows this pattern:
- an in-progress marker naming the start and end states;
- batches;
- a final record that clears the marker;
- recovery that replays from the marker and tolerates partly applied work.

The power-cut scenario (DS-23) adds the same crash injection between batches.

### 3.9 Isolate the code every node must agree on

The libbitcoinkernel project extracts consensus validation into a library without network,
wallet or settings dependencies. The older libbitcoinconsensus was removed in 28.0 after nearly
ten years of little use.

**BC-19.** This is OpenATCA's core/shell boundary (RULESET section B). What remains is splitting
`oa-track` off the platform maths library (B9). Until then, nodes on different machines cannot
agree bit for bit, and that split comes before the node network.

### 3.10 Rule changes activate together, from recorded state

BIP9 activates a soft fork once 95 % of a 2,016-block period signal readiness (1,916 blocks).
A block's activation state depends only on its ancestors. Taproot used Speedy Trial in 0.21.1, at
90 %.

**BC-20.** A change to safety rules activates on every node at once, at a stated time. That
happens only after every facility node has reported the new version installed and its rehearsal
comparison clean. The activation state is part of each checkpoint, so two nodes can never
disagree about which rules apply. The old version keeps running beside the new one during a
staged rollout, so the two can disagree visibly before activation. This is how the 2013 split was
caught.

### 3.11 Disclosure with stated classes and timelines

Bitcoin Core's policy of 2024 sorts vulnerabilities into four classes:
- **Low:** disclosed two weeks after the fixing major release.
- **Medium and High:** disclosed two weeks after the last affected release reaches end of life,
  about a year after the fixing release.
- **Critical:** handled case by case.

Two weeks before disclosure, it announces how many vulnerabilities and their severities. Bugs
that are easy to find get immediate point releases.

**BC-21.** OpenATCA publishes a security policy with classes and timelines. Aviation adds one
rule: a defect that can affect a safety function is reported to every operator at once, with the
mitigation, whatever its disclosure date.

## 4. Supply chain and keys

### 4.1 Reproducible, bootstrappable builds

Release 22.0 moved from Gitian to Guix (PR #15277 and the PRs that followed). The stated reason
was that Gitian depended on opaque Ubuntu binaries. Guix builds the toolchain from a small binary
seed, so the trusted binaries in the chain are few and visible.

The build removes every source of difference between machines:
- Guix is pinned to one commit by `guix time-machine`.
- The build runs in a pure container with fixed mount points.
- `SOURCE_DATE_EPOCH` is set to the last commit's time, and the locale is fixed.
- A modified working tree stops the build.
- One target (POWER little-endian) is disabled because it did not reproduce across build
  machines.

**BC-22.** OpenATCA's release build is reproducible and checked:
- the pinned toolchain (`rust-toolchain.toml`) and committed `Cargo.lock`;
- vendored dependency sources with their digests;
- path remapping and a fixed `SOURCE_DATE_EPOCH`;
- a container with fixed paths;
- a refusal to build from a modified tree.

CI builds every release twice on different hosts and compares digests. The configuration
management plan (section 7) states the intent but nothing checks it today.

Bootstrapping the Rust compiler from source (mrustc, as Guix does) is the further step that
removes trust in the compiler binary.

### 4.2 Many independent builders sign the same hashes

Each release in `bitcoin-core/guix.sigs` carries attestations from about 20 to 24 builders. An
attestation is a signed list of hashes of the outputs before and after code signing.
- Builders' results are combined once "6 or more people have guix-built and their results
  match".
- The Windows and macOS signing waits for 3 matching builds.
- The published `SHA256SUMS.asc` is the concatenation of the builders' signatures over the same
  hashes.
- `verify-binaries` lets a user require any number of good signatures from keys they trust.

**BC-23.** A release is deployable only when a stated number of independent builders have
produced identical hashes and signed them. The FAA's own build is one of them. A facility node
runs only a binary whose hash it can match to those signatures.

### 4.3 The source history cannot be altered unnoticed

Bitcoin Core protects its history in two ways:
- **`verify-commits`** checks every commit back to a fixed root, requiring a signature by one of
  five trusted keys. Each merge commit carries a SHA-512 of the whole tree.
- **The merge script** builds the merge locally, refuses symbolic links, and checks that the tree
  hash did not change between review and merge.

The project's notes say that with signing "even a compromised GitHub could not alter the sources
unnoticed."

**BC-24.** Landings on OpenATCA's main branch are signed. The landing step checks that the tree
merged is the tree reviewed and checked green. A verifier walks the history to a fixed root.

Today commits are unsigned and main has no branch protection; this closes that gap.

### 4.4 Review is recorded against an exact commit

Bitcoin Core records reviews against exact commits:
- An approval names the commit reviewed and how it was reviewed (tested, or read only).
- An objection needs a reason, or it may be disregarded.
- Consensus code, including refactors of it, has a higher bar and is discussed in public first.

**BC-25.** Every review in OpenATCA's record names the exact commit reviewed and the method used.
Changes to safety packages need a reviewer independent of the author (the existing ruleset
review rule). An approval on an older commit does not carry forward.

### 4.5 Fewer dependencies, and the remaining ones pinned and checked

Bitcoin Core has steadily removed dependencies:
- **OpenSSL:** removed entirely in 0.20.0 (PR #17265), after signature checking moved to
  libsecp256k1 in 0.12.0.
- **UPnP and NAT-PMP libraries:** removed in 29.0. NAT-PMP and PCP are now implemented in its own
  code.
- **BerkeleyDB and legacy wallets:** can no longer be loaded in 30.0.

The code it still takes from outside (LevelDB, crc32c, secp256k1, minisketch) is held as git
subtrees. `git-subtree-check.sh` proves the directory matches the upstream commit it claims. The
developer notes warn that a LevelDB change can change consensus.

**BC-26.** OpenATCA already writes its own SHA-256, compression, XML and parsers. The dependency
graph is checked mechanically (`check_f1a_dependency_graph.py`).

The remaining rule is that any outside code on a safety path is vendored, with a check that it
matches the upstream release it names. A change to it is reviewed as a safety change.

### 4.6 Release binaries are checked for their hardening

Bitcoin Core checks every release binary with two scripts:
- **`security-check.py`** requires:
  - position-independent code;
  - non-executable data;
  - full RELRO;
  - stack canaries;
  - separated code;
  - control-flow protection;
  - and the equivalents for Windows and macOS.
- **`symbol-check.py`** limits the C library version and the exported symbols.

**BC-27.** OpenATCA's release step runs the same kind of check on its binaries:
- position independence, non-executable stacks and RELRO;
- that overflow checks are compiled in;
- no unexpected dynamic dependencies.

### 4.7 Key custody: multisig, timelocks and offline signing

The wallet's key-custody features:
- **Offline signing:** partially signed transactions (BIP174) carry a spend between offline
  signers, with roles split into separate commands. External hardware signers plug in through a
  defined command interface.
- **Multisig:** descriptors and miniscript express m-of-n policies.
- **Timelocks:** `older()` and `after()`, including a multisig whose threshold relaxes after a
  date.
- **Secret memory:** key material sits in memory locked against swapping, excluded from core
  dumps (`MADV_DONTDUMP`) and wiped before it is freed.

Two of these protections fall short:
- If locking memory fails, the code carries on unlocked and does not log it.
- Covenant vaults, where a stolen key's spend can be cancelled during a delay, are not in
  Bitcoin: OP_VAULT (BIP345) is closed.

**BC-28.** Changes to membership, keys, adaptation and releases are documents signed in parts by
offline signers, m of n, held in hardware.

A change that grants power takes effect only after a stated delay, during which any other signer
can veto it. Bitcoin cannot do this without covenants, but our own protocol can. Revocation is
immediate.

Secret material is held in locked memory that cannot be dumped and is wiped on release, and
failing to lock it is an error, not a silent fallback.

### 4.8 Separate processes for separate trust

Bitcoin Core can run its node, wallet and graphical interface as separate processes talking over
IPC, so each has its own address space.

**BC-29.** The decoders that face the network run in a process separate from the core. A
compromised decoder can reach the core only through the input boundary, which validates and
records every input (NODE_NETWORK, core/shell boundary).

## 5. Code assurance

### 5.1 Assertions are never compiled out, and never check input

Bitcoin Core refuses to compile with assertions disabled: `NDEBUG` is an error. It has three
kinds of check:
- **`Assert`** always aborts.
- **`Assume`** aborts in debug and fuzzing builds and is ignored in production.
- **`CHECK_NONFATAL`** raises a recoverable error.

None may be used "to validate user, network or any other input".

**BC-30.** OpenATCA already compiles overflow checks into release builds and denies panics
outside tests (RULESET E3). It adopts the same three-way split of checks. A lint rule forbids
asserting on input; input is refused and counted, never asserted.

### 5.2 Fuzzing at scale, with a maintained corpus and differential targets

Bitcoin Core's fuzzing:
- **Targets:** about 195 as of April 2023, run under libFuzzer, AFL++ and honggfuzz. OSS-Fuzz runs
  them with address, undefined-behaviour and memory sanitizers.
- **Corpus:** maintained in `qa-assets`. Contributions are merged by set cover, and pruned at each
  branch so that coverage never drops.
- **Determinism:** a fuzzing build skips proof of work, RNG seeding and the clock.
- **Differential fuzzing:** bitcoinfuzz feeds the same inputs to 38 Bitcoin implementations and
  libraries and reports any disagreement. It has found parser bugs in btcd, rust-bitcoin and the
  miniscript libraries.

Its developers name the gaps:
- CI only replays the corpus;
- nobody knows how much computing power fuzzes the project;
- fuzzing adds only about 2 % to the mutation score (Jain et al., ISSRE 2023).

**BC-31.** OpenATCA runs 23 fuzz targets for 60 seconds each in CI, on committed seeds. It adds:
- a maintained corpus, merged by coverage and never allowed to lose it;
- a long-running fuzz job whose hours are recorded;
- differential fuzzing of its decoders against independent decoders used as outside tools (for
  example jASTERIX for ASTERIX, under its own licence, never copied in).

Fuzzing does not replace tests that fail on wrong results.

### 5.3 Concurrency and memory errors found by tools, not by luck

Bitcoin Core's CI runs:
- address, leak, undefined-behaviour, thread and memory sanitizers;
- a lock-order checker (`DEBUG_LOCKORDER`), which records each pair of locks taken and aborts on
  an inversion;
- lock annotations checked by the compiler.

Several real lock-order inversions were found this way.

**BC-32.** OpenATCA's core forbids `unsafe` and shared mutable state. Any `unsafe` in the shell
runs under Miri in CI, and any concurrent shell code has its lock order checked by a test.

### 5.4 Every random test can be replayed

Every unit test seeds its randomness from `RANDOM_CTX_SEED`, or logs the random seed it chose.
Functional tests accept `--randomseed`. CI runs unit tests in random order.

**BC-33.** Every test that uses randomness logs its seed and accepts it back. A failure in CI
reproduces locally from the log alone.

### 5.5 Mutation testing

Bitcoin Core's mutation testing:
- **bcore-mutation** runs weekly over part of the code base, taking over 30 hours.
- **Per change**, since 2026, it mutates only the touched lines and reports up to seven
  survivors.

**OpenATCA already goes further.** Every change to a safety package must leave zero surviving
mutants before it lands. That rule stays.

### 5.6 Cryptography held to exhaustive and constant-time tests

libsecp256k1 tests its secret-handling code in four ways:
- **Constant time:** it marks secret bytes as undefined for Valgrind and memory sanitizers, so any
  branch or memory access that depends on a secret is reported.
- **Exhaustive testing:** it tests the group law on curves of small order (13 by default).
- **Machine-checked proofs:** VST proofs cover parts of its field and scalar arithmetic.
- **A Sage prover** checks the group formulas.

Its developers note the limits:
- one fixed key;
- no view of timing inside the processor;
- proofs that are partial and self-reported.

**BC-34.** Where OpenATCA's numerics can be modelled over a reduced domain, they are checked
exhaustively over it. Kani proofs remain the main tool. Any OpenATCA code handling secret keys
(node signing) is tested for constant time in the same way.

## 6. Where OpenATCA must go further

Bitcoin Core's defences are tuned for a system that settles in hours and tolerates minutes of
uncertainty. Air traffic control needs a bad node isolated within seconds, and certification
needs evidence (DO-278A) that Bitcoin Core does not produce. OpenATCA therefore keeps its proofs,
zero-survivor mutation testing and requirement tracing alongside everything above.

Where Bitcoin Core's own sources name a gap, OpenATCA closes it rather than copying it:
- limits only per peer (BC-07);
- discouragement not saved across restarts (BC-06);
- anchors lost on a crash (BC-03);
- the better diversity measure shipped switched off (BC-04);
- fuzzing in CI that only replays (BC-31);
- memory locking that fails silently (BC-28).

## 7. Decisions

Status:
- **Have:** in place today.
- **Partly:** part is in place.
- **To build:** not started.
- **Review:** an existing design is to be checked against the decision.

| ID | Decision | Applies to | Status |
|---|---|---|---|
| BC-01 | Track capacity reserved per independent source group | Product | To build |
| BC-02 | No silent takeover of a confirmed track or identity | Product | Partly |
| BC-03 | Source and peer sets survive any restart | Product, nodes | To build |
| BC-04 | Independence counted by operator and sensor, on by default | Product | To build |
| BC-05 | Shed load by unique work and diversity | Product | To build |
| BC-06 | Invalid sources set aside at once, recorded and persistent | Product, nodes | Partly |
| BC-07 | Rate limit per source plus a global limit | Product | Partly |
| BC-08 | Unconfirmed claims in their own bounded pool | Product | Review |
| BC-09 | Fetch from peers one at a time with a derived delay bound | Nodes | To build |
| BC-10 | Node links mutually authenticated and encrypted | Nodes | To build |
| BC-11 | Refusals keyed to exact bytes, never to an inner identity | Product | Review |
| BC-12 | Capacities stated, versioned, identical and counted | Product, nodes | Partly |
| BC-13 | Weakening a check needs a stated reason and a failing test | Process | Partly |
| BC-14 | Safety state separated from local policy; only safety state compared | Nodes | To build |
| BC-15 | Shell caches salted per node and bounded | Product | Review |
| BC-16 | Snapshots pinned by signed hash and re-verified before service | Nodes | To build |
| BC-17 | Peer- or feed-derived time never moves the safety clock freely | Product, nodes | Review |
| BC-18 | In-progress marker and idempotent replay for every durable write | Product | Partly |
| BC-19 | Core isolated; `oa-track` split off platform maths | Product | Partly |
| BC-20 | Rule changes activate together from recorded state, after a mixed-version run | Nodes, process | To build |
| BC-21 | Security policy with classes, timelines and immediate operator notice | Process | To build |
| BC-22 | Reproducible release build, checked by a second host | Release | To build |
| BC-23 | Release deployable only with matching signed builds from independent builders | Release | To build |
| BC-24 | Signed landings, tree checked against the reviewed tree | Process | To build |
| BC-25 | Reviews name the exact commit and method | Process | Partly |
| BC-26 | Outside code on safety paths vendored and checked against upstream | Release | Partly |
| BC-27 | Release binaries checked for hardening | Release | To build |
| BC-28 | m-of-n offline signing, delayed grants with veto, locked secret memory | Nodes, process | To build |
| BC-29 | Network-facing decoders in a separate process | Product | To build |
| BC-30 | Three kinds of check; never assert on input | Product | Partly |
| BC-31 | Maintained corpus, long fuzz runs, differential fuzzing | Product | Partly |
| BC-32 | Miri on shell `unsafe`; lock order tested | Product | Review |
| BC-33 | Every random test logs and accepts its seed | Product | Review |
| BC-34 | Exhaustive checks on reduced domains; constant-time tests for key code | Product, nodes | Partly |

## Sources

Bitcoin Core source on GitHub (master, December 2026):
- `src/addrman.cpp`, `src/node/eviction.cpp`, `src/net.cpp` and `src/net_processing.cpp`;
- `src/headerssync.cpp`, `src/txrequest.h` and `src/node/txorphanage.h`;
- `src/validation.cpp`, `src/txdb.cpp`, `src/script/sigcache.cpp` and `src/policy/policy.h`;
- `src/util/check.h`, `src/sync.cpp` and `src/support/lockedpool.cpp`;
- `contrib/guix/`, `contrib/verify-commits/` and `contrib/verify-binaries/`;
- `doc/release-process.md`, `doc/developer-notes.md` and `doc/fuzzing.md`.

Pull requests: #9037, #9049, #9484, #14247, #15277, #16702, #17265, #17428, #19219, #19988,
#22387, #25717, #27213, #28956, #29575 and #31649.

BIPs 9, 50, 113, 174 and 324. Security advisories and disclosure policy at
bitcoincore.org/en/security-advisories.

Papers and other sources:
- Heilman, Kendler, Zohar and Goldberg, "Eclipse Attacks on Bitcoin's Peer-to-Peer Network",
  USENIX Security 2015.
- Tran et al., "A Stealthier Partitioning Attack against Bitcoin Peer-to-Peer Network" (Erebus),
  IEEE S&P 2020.
- Fuller and Khan, INVDoS (CVE-2018-17145), 2020.
- `bitcoin-core/guix.sigs`; bitcoinfuzz; the bcore-mutation report on Delving Bitcoin.
