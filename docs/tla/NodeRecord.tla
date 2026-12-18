---------------------------- MODULE NodeRecord ----------------------------
(***************************************************************************)
(* Bounded model of the node record, the comparison of checkpoints and    *)
(* the recovery and catch-up of a node (docs/NODE_NETWORK.md sections 3   *)
(* to 6). Three facility nodes consume the same ordered log. Each keeps   *)
(* its own record and, at the end of each comparison window, publishes a  *)
(* checkpoint: the record so far, the inputs of the window and the        *)
(* picture. A checkpoint that two serving nodes both hold is agreed. A    *)
(* node whose checkpoint differs from the agreed one is set aside         *)
(* (shadow) and classed by the input hash: different inputs are a         *)
(* data-path fault, the same inputs and a different picture a compute     *)
(* fault. A data-path node fetches the window's inputs from a peer and    *)
(* accepts them only if their hash is the agreed checkpoint's; a compute  *)
(* node starts again from a snapshot and accepts it only if its hash is   *)
(* the agreed checkpoint's. Either way it serves no position until it has *)
(* matched MatchesNeeded checkpoints in shadow.                           *)
(*                                                                        *)
(* What is abstracted: no cryptography (a hash is the value hashed, so    *)
(* two different values never collide); an input is its position in the   *)
(* log, and a forged input is the negative of a position; a picture is    *)
(* the record with a flag for a flipped bit; peers and time are not       *)
(* modelled beyond the interleaving of the nodes. The Merkle tree and its *)
(* proofs are not modelled: they are tested against brute-force           *)
(* recomputation in crates/oa-record. Liveness is not checked (no         *)
(* fairness is stated); only the safety properties below.                 *)
(*                                                                        *)
(* The bound on faults is one at a time: at most MaxFaults loses an input *)
(* or flips a bit across the whole run. Two nodes that fail the same way  *)
(* can agree on a false checkpoint; the network does not claim to catch   *)
(* that (docs/NODE_NETWORK.md section 7).                                 *)
(*                                                                        *)
(* The constants CheckFetchHash, CheckSnapshotHash and RequireShadow      *)
(* switch the three guards off for the weakened variants, which must      *)
(* fail (NodeRecord_WeakFetch.cfg, NodeRecord_WeakShadow.cfg).            *)
(*                                                                        *)
(* Run by tools/check_node_model.sh.                                      *)
(*                                                                        *)
(* Checked 17 Dec 2026 with TLC2 Version 2026.12.16.022133 (rev 7c00e6c,   *)
(* TLA+ tools 1.8.0, jar sha256 b6cd3c35...), Java 21.0.13, one worker.    *)
(* Bounds (NodeRecord.cfg): 3 nodes, MaxLen 6, WindowLen 2, MatchesNeeded  *)
(* 1, MaxFaults 1, all three guards on. Result: no error; 255,125 states   *)
(* generated, 56,493 distinct, depth 28, for TypeOK, AgreedMatchesTruth,   *)
(* AtMostOneAgreed, NoForgedInRecord and ServingAfterRecoveryIsCorrect.    *)
(* Weakened variants, each of which fails as it must:                      *)
(*   NodeRecord_WeakFetch.cfg (CheckFetchHash = FALSE): NoForgedInRecord   *)
(*     violated at state 12 (a forged window copy is replayed);            *)
(*   NodeRecord_WeakShadow.cfg (RequireShadow = FALSE):                    *)
(*     ServingAfterRecoveryIsCorrect violated at state 14 (a snapshot with *)
(*     the agreed hash and a wrong engine serves at once).                 *)
(* Reachability (tools/check_node_model.sh): a data-path class, a compute  *)
(* class and a recovered node serving again are each reachable.            *)
(* The bounds are small: they show the guards are what the properties      *)
(* depend on in this abstraction, not that the real code is correct.       *)
(***************************************************************************)
EXTENDS Naturals, Integers, Sequences, FiniteSets, TLC

CONSTANTS
    MaxLen,            \* inputs in the log
    WindowLen,         \* inputs in a comparison window
    MatchesNeeded,     \* consecutive agreeing windows before a rebuilt node serves
    MaxFaults,         \* lost inputs and flipped bits in the whole run
    CheckFetchHash,    \* a fetched window is accepted only if its hash is the agreed one
    CheckSnapshotHash, \* a snapshot is accepted only if its hash is the agreed one
    RequireShadow      \* a rebuilt node serves only after MatchesNeeded matches

ASSUME MaxLen \in Nat /\ WindowLen \in Nat /\ WindowLen >= 1 /\ MaxLen >= 2 * WindowLen + 1
ASSUME MatchesNeeded \in Nat /\ MaxFaults \in Nat
ASSUME CheckFetchHash \in BOOLEAN /\ CheckSnapshotHash \in BOOLEAN /\ RequireShadow \in BOOLEAN

Nodes == 1..3
\* No checkpoint yet: a record of the same shape, so TLC can compare it with a real one.
NoCp == [size |-> -1, root |-> <<>>, inputs |-> <<>>, state |-> [log |-> <<>>, flip |-> FALSE]]
WinOf(p) == (p - 1) \div WindowLen + 1
Abs(x) == IF x < 0 THEN -x ELSE x
\* The windows that close inside the log: a window closes when the first input of the next arrives.
Windows == 1..((MaxLen - 1) \div WindowLen)

VARIABLES
    cursor,     \* the next log position each node is given
    rec,        \* the record: the inputs consumed (a forged one is negative)
    flipped,    \* a bit of the engine's state is wrong
    mode,       \* "serving" or "shadow"
    matched,    \* consecutive agreeing windows seen in shadow
    published,  \* published[n][w]: the checkpoint of window w, or NoCp
    seen,       \* windows whose checkpoint the node has compared
    faults,     \* faults injected so far
    recovered,  \* the node finished its recovery
    class,      \* "none", "data" or "compute"
    badWin,     \* the window that showed the difference
    target      \* the agreed checkpoint it was compared with

vars == <<cursor, rec, flipped, mode, matched, published, seen, faults, recovered, class,
          badWin, target>>

TruePrefix(k) == [i \in 1..k |-> i]
WindowPart(r, w) == SelectSeq(r, LAMBDA x: WinOf(Abs(x)) = w)

CpOf(n, w) == [size   |-> Len(rec[n]),
               root   |-> rec[n],
               inputs |-> WindowPart(rec[n], w),
               state  |-> [log |-> rec[n], flip |-> flipped[n]]]

TrueCp(w) == [size   |-> w * WindowLen,
              root   |-> TruePrefix(w * WindowLen),
              inputs |-> WindowPart(TruePrefix(w * WindowLen), w),
              state  |-> [log |-> TruePrefix(w * WindowLen), flip |-> FALSE]]

Trusted == {n \in Nodes : mode[n] = "serving"}

Holders(w, c) == {m \in Trusted : published[m][w] = c}
AgreedSet(w) == {c \in {published[m][w] : m \in Trusted} : c # NoCp /\ Cardinality(Holders(w, c)) >= 2}
Agreed(w) == AgreedSet(w) # {}
AgreedCp(w) == CHOOSE c \in AgreedSet(w) : TRUE

TypeOK ==
    /\ cursor \in [Nodes -> 1..(MaxLen + 1)]
    /\ mode \in [Nodes -> {"serving", "shadow"}]
    /\ matched \in [Nodes -> Nat]
    /\ flipped \in [Nodes -> BOOLEAN]
    /\ faults \in 0..MaxFaults
    /\ recovered \in [Nodes -> BOOLEAN]
    /\ class \in [Nodes -> {"none", "data", "compute"}]

Init ==
    /\ cursor = [n \in Nodes |-> 1]
    /\ rec = [n \in Nodes |-> <<>>]
    /\ flipped = [n \in Nodes |-> FALSE]
    /\ mode = [n \in Nodes |-> "serving"]
    /\ matched = [n \in Nodes |-> 0]
    /\ published = [n \in Nodes |-> [w \in Windows |-> NoCp]]
    /\ seen = [n \in Nodes |-> {}]
    /\ faults = 0
    /\ recovered = [n \in Nodes |-> FALSE]
    /\ class = [n \in Nodes |-> "none"]
    /\ badWin = [n \in Nodes |-> 0]
    /\ target = [n \in Nodes |-> NoCp]

\* The window that ends before position p closes when p arrives, and its checkpoint is published.
PublishOnArrival(n, p) ==
    IF p > 1 /\ (p - 1) % WindowLen = 0
    THEN published' = [published EXCEPT ![n][WinOf(p) - 1] = CpOf(n, WinOf(p) - 1)]
    ELSE published' = published

\* The node is given the next input and records it.
Take(n) ==
    /\ cursor[n] <= MaxLen
    /\ PublishOnArrival(n, cursor[n])
    /\ rec' = [rec EXCEPT ![n] = Append(rec[n], cursor[n])]
    /\ cursor' = [cursor EXCEPT ![n] = cursor[n] + 1]
    /\ UNCHANGED <<flipped, mode, matched, seen, faults, recovered, class, badWin, target>>

\* Fault: the input never reaches the node (a data-path loss).
Lose(n) ==
    /\ cursor[n] <= MaxLen
    /\ faults < MaxFaults
    /\ PublishOnArrival(n, cursor[n])
    /\ cursor' = [cursor EXCEPT ![n] = cursor[n] + 1]
    /\ faults' = faults + 1
    /\ UNCHANGED <<rec, flipped, mode, matched, seen, recovered, class, badWin, target>>

\* Fault: a bit of the engine's state flips and the record does not show it (a compute fault).
Corrupt(n) ==
    /\ faults < MaxFaults
    /\ ~flipped[n]
    /\ flipped' = [flipped EXCEPT ![n] = TRUE]
    /\ faults' = faults + 1
    /\ UNCHANGED <<cursor, rec, mode, matched, published, seen, recovered, class, badWin, target>>

\* A node compares its checkpoint of window w with the agreed one, once the window is agreed.
Check(n, w) ==
    /\ w \in Windows
    /\ published[n][w] # NoCp
    /\ w \notin seen[n]
    /\ Agreed(w)
    /\ seen' = [seen EXCEPT ![n] = seen[n] \cup {w}]
    /\ IF published[n][w] = AgreedCp(w)
       THEN /\ matched' = [matched EXCEPT ![n] = IF mode[n] = "shadow" /\ recovered[n]
                                                 THEN matched[n] + 1 ELSE matched[n]]
            /\ UNCHANGED <<mode, recovered, class, badWin, target>>
       ELSE /\ mode' = [mode EXCEPT ![n] = "shadow"]
            /\ matched' = [matched EXCEPT ![n] = 0]
            /\ recovered' = [recovered EXCEPT ![n] = FALSE]
            \* Section 6: the input hash decides the class.
            /\ class' = [class EXCEPT ![n] =
                  IF published[n][w].inputs # AgreedCp(w).inputs \/ published[n][w].root # AgreedCp(w).root
                  THEN "data" ELSE "compute"]
            /\ badWin' = [badWin EXCEPT ![n] = w]
            /\ target' = [target EXCEPT ![n] = AgreedCp(w)]
    /\ UNCHANGED <<cursor, rec, flipped, published, faults>>

Fetched(w, forged) ==
    [i \in 1..WindowLen |-> IF forged THEN -((w - 1) * WindowLen + i) ELSE (w - 1) * WindowLen + i]

\* A data-path node fetches the window's inputs from a peer, which may send a forged copy, and
\* replays them. The copy is used only if its hash is the agreed checkpoint's.
Fetch(n, forged) ==
    LET w == badWin[n]
        new == Fetched(w, forged)
    IN  /\ mode[n] = "shadow" /\ class[n] = "data" /\ ~recovered[n]
        /\ (CheckFetchHash => WindowPart(new, w) = target[n].inputs)
        /\ rec' = [rec EXCEPT ![n] =
              SelectSeq(rec[n], LAMBDA x: WinOf(Abs(x)) < w) \o new
                \o SelectSeq(rec[n], LAMBDA x: WinOf(Abs(x)) > w)]
        /\ recovered' = [recovered EXCEPT ![n] = TRUE]
        /\ class' = [class EXCEPT ![n] = "none"]
        /\ matched' = [matched EXCEPT ![n] = 0]
        /\ seen' = [seen EXCEPT ![n] = {w2 \in Windows : published[n][w2] # NoCp}]
        /\ UNCHANGED <<cursor, flipped, mode, published, faults, badWin, target>>

\* A compute-fault node starts from a snapshot of the last agreed window and replays the log
\* from there. The donor's snapshot may claim the agreed hash and carry a wrong engine ("bad"), as
\* the engine has no hash of its own; a snapshot with another hash is offered too.
Rebuild(n, hashOk, content) ==
    /\ mode[n] = "shadow" /\ class[n] = "compute" /\ ~recovered[n]
    /\ (CheckSnapshotHash => hashOk)
    /\ rec' = [rec EXCEPT ![n] = TruePrefix(cursor[n] - 1)]
    /\ flipped' = [flipped EXCEPT ![n] = (content = "bad")]
    /\ recovered' = [recovered EXCEPT ![n] = TRUE]
    /\ class' = [class EXCEPT ![n] = "none"]
    /\ matched' = [matched EXCEPT ![n] = 0]
    /\ seen' = [seen EXCEPT ![n] = {w2 \in Windows : published[n][w2] # NoCp}]
    /\ UNCHANGED <<cursor, mode, published, faults, badWin, target>>

\* The node serves again after MatchesNeeded matches (or at once, in the weakened variant).
Promote(n) ==
    /\ mode[n] = "shadow" /\ recovered[n]
    /\ (RequireShadow => matched[n] >= MatchesNeeded)
    /\ mode' = [mode EXCEPT ![n] = "serving"]
    /\ UNCHANGED <<cursor, rec, flipped, matched, published, seen, faults, recovered, class,
                   badWin, target>>

Finished ==
    /\ \A n \in Nodes : cursor[n] > MaxLen
    /\ UNCHANGED vars

Next ==
    \/ \E n \in Nodes : Take(n) \/ Lose(n) \/ Corrupt(n) \/ Promote(n)
    \/ \E n \in Nodes, w \in Windows : Check(n, w)
    \/ \E n \in Nodes, f \in BOOLEAN : Fetch(n, f)
    \/ \E n \in Nodes, h \in BOOLEAN, c \in {"good", "bad"} : Rebuild(n, h, c)
    \/ Finished

Spec == Init /\ [][Next]_vars

(***************************************************************************)
(* Safety                                                                  *)
(***************************************************************************)

\* No two serving nodes agree on a checkpoint that is not the true one (one fault at a time).
AgreedMatchesTruth ==
    \A w \in Windows : Agreed(w) => AgreedCp(w) = TrueCp(w)

\* Count never has to choose between claims here: two different claims that each have two holders
\* need four serving nodes, and the model has three. The rule for the four-node case (a split,
\* decided by replay and not by count) is in the Rust tests of `agreed_checkpoint`.
AtMostOneAgreed == \A w \in Windows : Cardinality(AgreedSet(w)) <= 1

\* A fetched input that was forged never enters a record.
NoForgedInRecord ==
    \A n \in Nodes : \A i \in 1..Len(rec[n]) : rec[n][i] > 0

\* A rebuilt node that serves again has the true record and the true engine.
ServingAfterRecoveryIsCorrect ==
    \A n \in Nodes :
        (mode[n] = "serving" /\ recovered[n]) =>
            (~flipped[n] /\ rec[n] = TruePrefix(cursor[n] - 1))

(***************************************************************************)
(* Reachability, so that the safety checks above are not vacuous. Each of  *)
(* these is false in the model on purpose; tools/check_node_model.sh runs  *)
(* them as invariants and requires TLC to find the counterexample.         *)
(***************************************************************************)
NeverClassedData == \A n \in Nodes : class[n] # "data"
NeverClassedCompute == \A n \in Nodes : class[n] # "compute"
NeverServesAfterRecovery == \A n \in Nodes : ~(mode[n] = "serving" /\ recovered[n])

=============================================================================
