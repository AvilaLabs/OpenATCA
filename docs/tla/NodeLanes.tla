---------------------------- MODULE NodeLanes ----------------------------
(***************************************************************************)
(* Bounded model of the two lanes of a node and the rule for an alarm      *)
(* (docs/NODE_NETWORK.md section 6). Two nodes receive reports that belong *)
(* to one comparison window by their measurement time. Each report may     *)
(* reach a node before the window closes there, or not at all in time; the *)
(* two nodes need not agree on which. The live lane is not modelled: it    *)
(* reads only the node's own reports, and nothing here changes it.         *)
(*                                                                         *)
(* The comparison lane works in order. When the window has closed at both  *)
(* nodes they exchange the list of reports they hold; each fetches what it *)
(* lacks, accepted only by hash (a report is its identity here, so a       *)
(* fetched copy is always the report). Only then is the state computed,    *)
(* over the reconciled set, and checkpointed. A checkpoint is the          *)
(* reconciled set and the state. Two checkpoints with the same set and a   *)
(* different state are a compute fault and raise the alarm; a node whose   *)
(* set differs had a data-path fault, which is counted as a fetch and      *)
(* raises nothing.                                                         *)
(*                                                                         *)
(* The safety property is NoFalseAlarm: an alarm is raised only when a     *)
(* state really differs over identical reconciled inputs (a bit was        *)
(* flipped at one node). The weakened variant (CompareBeforeReconcile)     *)
(* compares the states the nodes computed over what each held when the     *)
(* window closed; a report inside the window at one node and outside at    *)
(* another then raises an alarm with nothing wrong, and the property fails.*)
(*                                                                         *)
(* Run by tools/check_node_model.sh. Liveness is not checked.              *)
(*                                                                         *)
(* Checked 18 Dec 2026 with TLC2 Version 2026.12.16.022133 (TLA+ tools     *)
(* 1.8.0), one worker. NodeLanes.cfg (2 nodes, 3 reports, 1 flip): no      *)
(* error, 3,777 states generated, 1,472 distinct, for TypeOK, NoFalseAlarm,*)
(* ReconciledSetsAgree and AlarmOnlyOnSameInputs. NodeLanes_WeakCompare.cfg*)
(* (compare before reconciling, no flip): NoFalseAlarm violated, a false   *)
(* alarm with nothing wrong (277 states generated). A fetch and an alarm   *)
(* are each reachable (NeverFetches, NeverAlarms violated).                *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    NReports,               \* reports of the window
    MaxFlips,               \* bit flips in the whole run
    CompareBeforeReconcile  \* the weakened variant

ASSUME NReports \in Nat /\ NReports >= 1 /\ MaxFlips \in Nat /\ CompareBeforeReconcile \in BOOLEAN

Nodes == {1, 2}
Reports == 1..NReports

VARIABLES
    arrived,     \* reports each node received before its window closed
    closed,      \* the window has closed at the node
    flipped,     \* the node's comparison engine has a flipped bit
    reconciled,  \* the set the node reconciled, or the empty marker before
    done,        \* the node reconciled and checkpointed
    cp,          \* the node's comparison checkpoint
    fetches,     \* reports fetched, counted
    alarm,       \* an alarm was raised
    flips

vars == <<arrived, closed, flipped, reconciled, done, cp, fetches, alarm, flips>>

StateOf(set, flip) == [set |-> set, flip |-> flip]

Init ==
    /\ arrived = [n \in Nodes |-> {}]
    /\ closed = [n \in Nodes |-> FALSE]
    /\ flipped = [n \in Nodes |-> FALSE]
    /\ reconciled = [n \in Nodes |-> {}]
    /\ done = [n \in Nodes |-> FALSE]
    /\ cp = [n \in Nodes |-> [inputs |-> {}, state |-> StateOf({}, FALSE)]]
    /\ fetches = 0
    /\ alarm = FALSE
    /\ flips = 0

\* A report reaches the node in time; any report, any order (timing is not the model's concern).
Arrive(n, r) ==
    /\ ~closed[n] /\ r \notin arrived[n]
    /\ arrived' = [arrived EXCEPT ![n] = arrived[n] \cup {r}]
    /\ UNCHANGED <<closed, flipped, reconciled, done, cp, fetches, alarm, flips>>

\* The window closes at the node by the rule every node applies the same way.
Close(n) ==
    /\ ~closed[n]
    /\ closed' = [closed EXCEPT ![n] = TRUE]
    /\ UNCHANGED <<arrived, flipped, reconciled, done, cp, fetches, alarm, flips>>

Flip(n) ==
    /\ flips < MaxFlips /\ ~flipped[n] /\ ~done[n]
    /\ flipped' = [flipped EXCEPT ![n] = TRUE]
    /\ flips' = flips + 1
    /\ UNCHANGED <<arrived, closed, reconciled, done, cp, fetches, alarm>>

\* Both windows are closed: the node takes the union of what both hold (fetching what it lacks,
\* by hash) and only then computes and checkpoints its state.
Reconcile(n) ==
    LET all == arrived[1] \cup arrived[2]
    IN  /\ closed[1] /\ closed[2] /\ ~done[n]
        /\ reconciled' = [reconciled EXCEPT ![n] = all]
        /\ fetches' = fetches + Cardinality(all \ arrived[n])
        /\ cp' = [cp EXCEPT ![n] = [inputs |-> all, state |-> StateOf(all, flipped[n])]]
        /\ done' = [done EXCEPT ![n] = TRUE]
        /\ UNCHANGED <<arrived, closed, flipped, alarm, flips>>

\* Comparison. Strong: only after both nodes reconciled, and the alarm needs the same inputs
\* and different states. Weak: as soon as both windows have closed, on what each node held,
\* the states being computed from that, and the alarm needs only different states.
Compare ==
    /\ ~alarm
    /\ IF CompareBeforeReconcile
       THEN /\ closed[1] /\ closed[2]
            /\ StateOf(arrived[1], flipped[1]) # StateOf(arrived[2], flipped[2])
       ELSE /\ done[1] /\ done[2]
            /\ cp[1].inputs = cp[2].inputs
            /\ cp[1].state # cp[2].state
    /\ alarm' = TRUE
    /\ UNCHANGED <<arrived, closed, flipped, reconciled, done, cp, fetches, flips>>

Finished == /\ done[1] /\ done[2] /\ UNCHANGED vars

Next ==
    \/ \E n \in Nodes, r \in Reports : Arrive(n, r)
    \/ \E n \in Nodes : Close(n) \/ Flip(n) \/ Reconcile(n)
    \/ Compare
    \/ Finished
    \/ (CompareBeforeReconcile /\ closed[1] /\ closed[2] /\ UNCHANGED vars)

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ arrived \in [Nodes -> SUBSET Reports]
    /\ alarm \in BOOLEAN
    /\ flips \in 0..MaxFlips

\* An alarm is raised only if a state really differs over identical inputs: a bit was flipped.
NoFalseAlarm == alarm => flips > 0

\* Reconciled nodes hold the same set, whatever each received in time: a timing difference is
\* only a fetch.
ReconciledSetsAgree == (done[1] /\ done[2]) => reconciled[1] = reconciled[2]

\* The alarm is never raised from checkpoints whose inputs differ.
AlarmOnlyOnSameInputs == (alarm /\ done[1] /\ done[2]) => cp[1].inputs = cp[2].inputs

\* Reachability (false on purpose; run by tools/check_node_model.sh).
NeverFetches == fetches = 0
NeverAlarms == ~alarm
=============================================================================
