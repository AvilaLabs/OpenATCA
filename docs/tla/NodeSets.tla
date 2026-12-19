---------------------------- MODULE NodeSets ----------------------------
(***************************************************************************)
(* Bounded model of the growing member set of a window (docs/NODE_NETWORK  *)
(* .md section 6b). Nodes adopt a window with the summaries they hold when *)
(* they stop waiting (a member that is dead or cut off is waited for a     *)
(* fixed time and no longer), and a summary that arrives later is added:   *)
(* the node goes back, adopts the larger set and publishes a revision. The *)
(* set of a window only grows, whatever order the summaries arrive in.     *)
(*                                                                         *)
(* A checkpoint here is the set of members it was built from and the state *)
(* over that set; the state differs from another node's over the same set  *)
(* only if a bit was flipped at one of them (a compute fault). A node      *)
(* compares a checkpoint of a peer with its own only when the sets are the *)
(* same: a different set is a different input, never an alarm. In the      *)
(* regional network the same holds for the whole run of windows at once    *)
(* (the sets of every window before it, the cover of a checkpoint); one    *)
(* window is modelled, and the simulator carries the rest.                 *)
(*                                                                         *)
(* Properties (safety, by invariants; the deadlock check of TLC gives the  *)
(* last):                                                                  *)
(*   NoFalseAlarm        an alarm is raised only if a bit was flipped.     *)
(*   RevisionsGrow       each revision a node published has a set that is  *)
(*                       a strict superset of the set it replaced.         *)
(*   OneBodyPerSet       a node publishes at most one checkpoint for a     *)
(*                       window and a set.                                 *)
(*   Convergence         once every summary has reached every node the     *)
(*                       model has no state without a step except the one  *)
(*                       in which all nodes hold the same set: a node that *)
(*                       never revises, or revises too little, is a        *)
(*                       deadlock of TLC.                                  *)
(* A summary can arrive at any time and in any order, or never in the run    *)
(* (no fairness; a run in which it never arrives is a prefix of one in     *)
(* which it does, so the safety properties cover it).                      *)
(*                                                                         *)
(* The constants CompareAnySet, ShrinkRevision, RepublishSameSet and       *)
(* NeverRevise switch each rule off for the weakened variants, which must  *)
(* fail (NodeSets_Weak*.cfg).                                              *)
(*                                                                         *)
(* A node compares a checkpoint of a peer that it holds with its own; the  *)
(* model lets it compare any checkpoint the peer ever published, so a late *)
(* or reordered message is covered.                                        *)
(*                                                                         *)
(* A member that lies (TwoFaced): the last member may sign two different   *)
(* summaries of the window, one for some nodes and one for others (X and   *)
(* Y). What a node holds for each member is a value that only goes up:     *)
(* nothing, one summary, or VOID ("V", two different summaries signed by   *)
(* the member, which every node that holds both can prove to any other).   *)
(* Two nodes that hold X and Y have equal sets and different inputs; they  *)
(* exchange what they hold (Pass), the one that holds both makes the       *)
(* member VOID, and the proof, a value above both, reaches the rest. The   *)
(* join of two values does not depend on the order. A void member's        *)
(* reports are left out of the window (it is a member of the set with its  *)
(* value, and the checkpoint over it is the same at every node that holds  *)
(* the same values). NoVoid (the first summary wins) and NoExchange (equal *)
(* sets are never compared for their inputs) must each leave nodes with    *)
(* different values for ever: a deadlock of TLC. Only the lying member can *)
(* ever be VOID (HonestNeverVoid).                                         *)
(*                                                                         *)
(* Run by tools/check_node_model.sh.                                       *)
(*                                                                         *)
(* Checked 18 Dec 2026 with TLC2 Version 2026.12.16.022133 (TLA+ tools     *)
(* 1.8.0), one worker. NodeSets.cfg (3 members, 1 flip): no error, 617,821 *)
(* states generated, 99,496 distinct, for TypeOK, NoFalseAlarm,            *)
(* RevisionsGrow and OneBodyPerSet, and no deadlock other than the         *)
(* finished state. NodeSets_WeakCompare (no flip): NoFalseAlarm violated.  *)
(* NodeSets_WeakShrink: RevisionsGrow violated. NodeSets_WeakRepublish:    *)
(* OneBodyPerSet violated. NodeSets_WeakNoRevise: deadlock with unequal    *)
(* sets. A revision and an alarm are each reachable (NeverRevised,         *)
(* NeverAlarms violated). NodeSets_Liar (3 members, the last may send two  *)
(* summaries, no flip): no error, 21,325 states generated, 6,948 distinct, *)
(* for the same invariants and HonestNeverVoid. NodeSets_LiarNoVoid and    *)
(* NodeSets_LiarNoExchange: deadlock with different values. A void member  *)
(* is reachable (NeverVoid violated).                                      *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    NMembers,         \* members of the network
    MaxFlips,         \* bit flips in the whole run
    CompareAnySet,    \* weakened: checkpoints of different sets are compared as if equal
    ShrinkRevision,   \* weakened: a revision may drop a member
    RepublishSameSet, \* weakened: a node may publish again for the set it already has
    NeverRevise,      \* weakened: a node never revises
    TwoFaced,         \* the last member may sign two different summaries of the window
    NoVoid,           \* weakened: a node keeps the first summary of a member and ignores another
    NoExchange        \* weakened: nodes never pass on what they hold of a member

ASSUME NMembers \in Nat /\ NMembers >= 2 /\ MaxFlips \in Nat
ASSUME CompareAnySet \in BOOLEAN /\ ShrinkRevision \in BOOLEAN
ASSUME RepublishSameSet \in BOOLEAN /\ NeverRevise \in BOOLEAN
ASSUME TwoFaced \in BOOLEAN /\ NoVoid \in BOOLEAN /\ NoExchange \in BOOLEAN

Members == 1..NMembers

\* What a node holds for a member: nothing, one summary (X or Y), or the proof of two (V).
Values == {"none", "X", "Y", "V"}
Liar == NMembers

\* The nodes that follow the rules: all of them, or all but the member that lies (what it holds
\* for itself is its own business, and nobody waits for it).
Nodes == IF TwoFaced THEN 1..(NMembers - 1) ELSE Members

\* The summaries a member can give a node.
Offered(m) == IF TwoFaced /\ m = Liar THEN {"X", "Y"} ELSE {"X"}

\* What a node holds after it learns a value: the join, which only goes up and does not depend
\* on the order. The weakened rule keeps the first.
Merge(a, b) ==
    IF NoVoid THEN IF a = "none" THEN b ELSE a
    ELSE IF a = "none" THEN b
    ELSE IF b = "none" THEN a
    ELSE IF a = b THEN a
    ELSE "V"

\* a is at or below b in the order none < X, Y < V.
Below(a, b) == a = "none" \/ a = b \/ b = "V"

VARIABLES
    held,       \* the summaries each node holds (its own always)
    adopted,    \* the node has adopted the window
    cp,         \* the node's latest checkpoint: the set and whether a bit was flipped when computed
    flipped,    \* a bit is flipped in the node's engine
    history,    \* every checkpoint a node published, in order
    alarm,
    flips

vars == <<held, adopted, cp, flipped, history, alarm, flips>>

None == [set |-> [m \in Members |-> "none"], flip |-> FALSE]

\* a is a strict superset of b: every member's value is at least as high, and one is higher.
Superset(a, b) == (\A m \in Members : Below(b[m], a[m])) /\ a # b

Init ==
    /\ held = [n \in Members |-> [m \in Members |-> IF m = n THEN "X" ELSE "none"]]
    /\ adopted = [n \in Members |-> FALSE]
    /\ cp = [n \in Members |-> None]
    /\ flipped = [n \in Members |-> FALSE]
    /\ history = [n \in Members |-> <<>>]
    /\ alarm = FALSE
    /\ flips = 0

\* The summary of member m reaches node n (any order, any time); the lying member's may be
\* either of two, and one node is told only one of them by the liar (if it holds both, it holds
\* the proof, which is the more that Pass models).
Learn(n, m, v) ==
    /\ m # n /\ v \in Offered(m)
    /\ held[n][m] = "none"   \* a node hears each member's own message once, and what peers pass on
    /\ held' = [held EXCEPT ![n][m] = Merge(held[n][m], v)]
    /\ UNCHANGED <<adopted, cp, flipped, history, alarm, flips>>

\* Node n tells node q what it holds for member m (the exchange of summaries that equal sets of
\* different inputs start, and the proof of a void member).
Pass(n, q, m) ==
    /\ ~NoExchange /\ n # q /\ m # q /\ held[n][m] # "none"
    /\ Merge(held[q][m], held[n][m]) # held[q][m]
    /\ held' = [held EXCEPT ![q][m] = Merge(held[q][m], held[n][m])]
    /\ UNCHANGED <<adopted, cp, flipped, history, alarm, flips>>

\* A bit flips in the node's engine; its next checkpoint is computed with it.
Flip(n) ==
    /\ flips < MaxFlips /\ ~flipped[n]
    /\ flipped' = [flipped EXCEPT ![n] = TRUE]
    /\ flips' = flips + 1
    /\ UNCHANGED <<held, adopted, cp, history, alarm>>

Publish(n, set) ==
    LET new == [set |-> set, flip |-> flipped[n]]
    IN  /\ cp' = [cp EXCEPT ![n] = new]
        /\ history' = [history EXCEPT ![n] = Append(history[n], new)]

\* The node stops waiting and adopts with what it holds.
Adopt(n) ==
    /\ ~adopted[n]
    /\ adopted' = [adopted EXCEPT ![n] = TRUE]
    /\ Publish(n, held[n])
    /\ UNCHANGED <<held, flipped, alarm, flips>>

\* A summary came after the adoption: the node goes back, adopts the larger set and publishes it.
\* A node whose held set is not larger has nothing to revise.
Revise(n) ==
    /\ ~NeverRevise
    /\ adopted[n]
    /\ IF RepublishSameSet
       THEN \A m \in Members : Below(cp[n].set[m], held[n][m])
       ELSE Superset(held[n], cp[n].set)
    /\ Publish(n, held[n])
    /\ UNCHANGED <<held, adopted, flipped, alarm, flips>>

\* The weakened rule: the revision drops the lowest member the set had and adds the new ones.
ShrinkingRevise(n) ==
    /\ ShrinkRevision /\ ~NeverRevise
    /\ adopted[n] /\ Superset(held[n], cp[n].set)
    /\ \E d \in Members \ {n} :
         /\ held[n][d] # "none"
         /\ Publish(n, [held[n] EXCEPT ![d] = "none"])
    /\ UNCHANGED <<held, adopted, flipped, alarm, flips>>

\* Node n compares a checkpoint m published (the latest, or an earlier one that reaches n late:
\* any of them) with its own. Strong: only the same set is compared, and the alarm needs a
\* different state. Weak: the sets are not looked at.
Compare(n, m, i) ==
    /\ ~alarm /\ m # n /\ adopted[n] /\ i \in 1..Len(history[m])
    /\ LET theirs == history[m][i]
       IN  IF CompareAnySet
           THEN theirs # cp[n]
           ELSE /\ theirs.set = cp[n].set
                /\ theirs.flip # cp[n].flip
    /\ alarm' = TRUE
    /\ UNCHANGED <<held, adopted, cp, flipped, history, flips>>

\* Done: every node has every summary and has revised to it.
Finished ==
    /\ \A n \in Nodes :
         /\ adopted[n] /\ cp[n].set = held[n]
         /\ \A m \in Members : held[n][m] # "none" /\ held[n][m] = held[1][m]
    /\ UNCHANGED vars

Next ==
    \/ \E n \in Nodes, m \in Members : (\E v \in Values : Learn(n, m, v))
                             \/ (\E i \in 1..NMembers * 2 : Compare(n, m, i))
                             \/ (\E q \in Nodes : Pass(n, q, m))
    \/ \E n \in Nodes : Flip(n) \/ Adopt(n) \/ Revise(n) \/ ShrinkingRevise(n)
    \/ Finished

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ held \in [Members -> [Members -> Values]]
    /\ alarm \in BOOLEAN
    /\ flips \in 0..MaxFlips

\* An alarm is raised only if a bit really was flipped: a different set is never an alarm.
NoFalseAlarm == alarm => flips > 0

\* Every revision a node published is a strict superset of the one before it.
RevisionsGrow ==
    \A n \in Members : \A i \in 2..Len(history[n]) :
        Superset(history[n][i].set, history[n][i-1].set)

\* A node publishes at most one checkpoint for a set (the same set is never published twice).
OneBodyPerSet ==
    \A n \in Members : \A i, j \in 1..Len(history[n]) :
        history[n][i].set = history[n][j].set => i = j

\* Only the lying member can ever be VOID, and only where it can sign two summaries.
HonestNeverVoid ==
    \A n \in Nodes, m \in Members : held[n][m] = "V" => (TwoFaced /\ m = Liar)

\* Reachability (false on purpose; run by tools/check_node_model.sh).
NeverRevised == \A n \in Members : Len(history[n]) < 2
NeverAlarms == ~alarm
NeverVoid == \A n \in Nodes, m \in Members : held[n][m] # "V"
=============================================================================
