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
(* Run by tools/check_node_model.sh.                                       *)
(*                                                                         *)
(* Checked 18 Dec 2026 with TLC2 Version 2026.12.16.022133 (TLA+ tools     *)
(* 1.8.0), one worker. NodeSets.cfg (3 members, 1 flip): no error, 341,389 *)
(* states generated, 99,496 distinct, for TypeOK, NoFalseAlarm,            *)
(* RevisionsGrow and OneBodyPerSet, and no deadlock other than the         *)
(* finished state. NodeSets_WeakCompare (no flip): NoFalseAlarm violated.  *)
(* NodeSets_WeakShrink: RevisionsGrow violated. NodeSets_WeakRepublish:    *)
(* OneBodyPerSet violated. NodeSets_WeakNoRevise: deadlock with unequal    *)
(* sets. A revision and an alarm are each reachable (NeverRevised,         *)
(* NeverAlarms violated).                                                  *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, Sequences, TLC

CONSTANTS
    NMembers,         \* members of the network
    MaxFlips,         \* bit flips in the whole run
    CompareAnySet,    \* weakened: checkpoints of different sets are compared as if equal
    ShrinkRevision,   \* weakened: a revision may drop a member
    RepublishSameSet, \* weakened: a node may publish again for the set it already has
    NeverRevise       \* weakened: a node never revises

ASSUME NMembers \in Nat /\ NMembers >= 2 /\ MaxFlips \in Nat
ASSUME CompareAnySet \in BOOLEAN /\ ShrinkRevision \in BOOLEAN
ASSUME RepublishSameSet \in BOOLEAN /\ NeverRevise \in BOOLEAN

Members == 1..NMembers

VARIABLES
    held,       \* the summaries each node holds (its own always)
    adopted,    \* the node has adopted the window
    cp,         \* the node's latest checkpoint: the set and whether a bit was flipped when computed
    flipped,    \* a bit is flipped in the node's engine
    history,    \* every checkpoint a node published, in order
    alarm,
    flips

vars == <<held, adopted, cp, flipped, history, alarm, flips>>

None == [set |-> {}, flip |-> FALSE]

\* a is a strict superset of b.
Superset(a, b) == b \subseteq a /\ a # b

Init ==
    /\ held = [n \in Members |-> {n}]
    /\ adopted = [n \in Members |-> FALSE]
    /\ cp = [n \in Members |-> None]
    /\ flipped = [n \in Members |-> FALSE]
    /\ history = [n \in Members |-> <<>>]
    /\ alarm = FALSE
    /\ flips = 0

\* The summary of member m reaches node n (any order, any time).
Learn(n, m) ==
    /\ m # n /\ m \notin held[n]
    /\ held' = [held EXCEPT ![n] = held[n] \cup {m}]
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
       THEN cp[n].set \subseteq held[n]
       ELSE Superset(held[n], cp[n].set)
    /\ Publish(n, held[n])
    /\ UNCHANGED <<held, adopted, flipped, alarm, flips>>

\* The weakened rule: the revision drops the lowest member the set had and adds the new ones.
ShrinkingRevise(n) ==
    /\ ShrinkRevision /\ ~NeverRevise
    /\ adopted[n] /\ Superset(held[n], cp[n].set)
    /\ \E d \in cp[n].set \ {n} :
         Publish(n, (held[n] \ {d}))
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
    /\ \A n \in Members : adopted[n] /\ held[n] = Members /\ cp[n].set = Members
    /\ UNCHANGED vars

Next ==
    \/ \E n, m \in Members : Learn(n, m) \/ (\E i \in 1..NMembers : Compare(n, m, i))
    \/ \E n \in Members : Flip(n) \/ Adopt(n) \/ Revise(n) \/ ShrinkingRevise(n)
    \/ Finished

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ held \in [Members -> SUBSET Members]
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

\* Reachability (false on purpose; run by tools/check_node_model.sh).
NeverRevised == \A n \in Members : Len(history[n]) < 2
NeverAlarms == ~alarm
=============================================================================
