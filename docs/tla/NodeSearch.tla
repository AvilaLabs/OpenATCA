---------------------------- MODULE NodeSearch ----------------------------
(***************************************************************************)
(* Bounded model of a memory (docs/requirements/node-network.md,           *)
(* OA-NOD-032). A node forgets a window: it no longer takes summaries of   *)
(* it, no longer passes on what it holds for it, and nobody asks it about  *)
(* it, but the record it adopted (the chain of every window before the     *)
(* latest) still holds what it took then. Two healthy nodes and a member   *)
(* that may sign two different summaries of each of two windows (X and Y): *)
(* each node holds, for each window, none, one summary or VOID (the proof  *)
(* of two, a value above both). The record of a node holds for a window    *)
(* the value the node adopted it with; a revision (the deep path goes back *)
(* over any window) brings it to what the node holds now.                  *)
(*                                                                         *)
(* Without the search the nodes can end with the same members in every     *)
(* window and different records for good: node 1 took X and node 2 took Y  *)
(* of window 1, both forgot it before the two summaries met, and nothing   *)
(* passes either on. The search finds the first window in which the two    *)
(* records differ and the headers of it, from the log, whatever its age:   *)
(* the node that holds one summary gets the other and makes the member     *)
(* VOID, the revision follows. NoSearch and NoOldSearch (the search only   *)
(* for windows both still hold) must each leave the nodes with different   *)
(* records for ever: a deadlock of TLC. The state with the same value in   *)
(* every window at both nodes, revised to it, is the finished one.         *)
(*                                                                         *)
(* The model is a bound, not the machine: what a node forgets and when is  *)
(* free (any window it holds, at any time); the search is one step that    *)
(* needs both records adopted. Checked with NodeSearch.cfg (2 nodes, 2     *)
(* windows) by tools/check_node_model.sh, 19 Dec 2026, TLC2 1.8.0, one     *)
(* worker: NodeSearch passes (100,369 states generated, 22,500 distinct,   *)
(* no deadlock other than the finished state); NodeSearch_NoSearch and     *)
(* NodeSearch_NoOldSearch end in a deadlock with records that differ       *)
(* (75,862 and 76,630 generated, 19,269 distinct); NeverApart and          *)
(* NeverVoid are violated (the model is not vacuous). Two windows are the  *)
(* least that tell a window older than the memory from the newest; the     *)
(* model does not say how long a memory is.                                *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    NoSearch,     \* weakened: nothing searches for a difference between records
    NoOldSearch   \* weakened: the search is for windows both nodes still hold only

ASSUME NoSearch \in BOOLEAN /\ NoOldSearch \in BOOLEAN

Nodes == 1..2
Windows == 1..2
Values == {"none", "X", "Y", "V"}

Merge(a, b) ==
    IF a = "none" THEN b
    ELSE IF b = "none" THEN a
    ELSE IF a = b THEN a
    ELSE "V"

VARIABLES
    held,    \* what each node holds of the member for each window
    rec,     \* what each node adopted each window with ("none": not adopted yet)
    inmem    \* the windows a node still holds in memory

vars == <<held, rec, inmem>>

Init ==
    /\ held = [n \in Nodes |-> [w \in Windows |-> "none"]]
    /\ rec = [n \in Nodes |-> [w \in Windows |-> "none"]]
    /\ inmem = [n \in Nodes |-> [w \in Windows |-> TRUE]]

\* The member's summary of a window reaches a node that holds none and has the window in memory
\* (one is told X and the other Y, or both the same). An older window is refused.
Learn(n, w, v) ==
    /\ v \in {"X", "Y"} /\ held[n][w] = "none" /\ inmem[n][w]
    /\ held' = [held EXCEPT ![n][w] = v]
    /\ UNCHANGED <<rec, inmem>>

\* A node adopts a window with what it holds.
Adopt(n, w) ==
    /\ rec[n][w] = "none" /\ held[n][w] # "none"
    /\ rec' = [rec EXCEPT ![n][w] = held[n][w]]
    /\ UNCHANGED <<held, inmem>>

\* A node revises a window to what it holds now (the deep path goes back over any window).
Revise(n, w) ==
    /\ rec[n][w] # "none" /\ rec[n][w] # held[n][w]
    /\ rec' = [rec EXCEPT ![n][w] = held[n][w]]
    /\ UNCHANGED <<held, inmem>>

\* A node forgets a window it adopted and holds.
Forget(n, w) ==
    /\ inmem[n][w] /\ rec[n][w] # "none"
    /\ inmem' = [inmem EXCEPT ![n][w] = FALSE]
    /\ UNCHANGED <<held, rec>>

\* The exchange of what two nodes hold of a window, while both have it in memory.
Pass(n, q, w) ==
    /\ n # q /\ inmem[n][w] /\ inmem[q][w] /\ held[n][w] # "none"
    /\ Merge(held[q][w], held[n][w]) # held[q][w]
    /\ held' = [held EXCEPT ![q][w] = Merge(held[q][w], held[n][w])]
    /\ UNCHANGED <<rec, inmem>>

\* The search: two nodes that hold a value in every window and whose records differ in a window
\* find the first such window and the headers of it (from the log, at any age): the node gets
\* the value the other holds there.
Search(n, q) ==
    /\ ~NoSearch /\ n # q
    /\ \A w \in Windows : held[n][w] # "none" /\ held[q][w] # "none" /\ rec[n][w] # "none" /\ rec[q][w] # "none"
    /\ \E w \in Windows :
         /\ rec[n][w] # rec[q][w]
         /\ \A u \in Windows : u < w => rec[n][u] = rec[q][u]
         /\ NoOldSearch => (inmem[n][w] /\ inmem[q][w])
         /\ Merge(held[n][w], held[q][w]) # held[n][w]
         /\ held' = [held EXCEPT ![n][w] = Merge(held[n][w], held[q][w])]
    /\ UNCHANGED <<rec, inmem>>

Finished ==
    /\ \A n \in Nodes, w \in Windows :
         /\ held[n][w] # "none" /\ rec[n][w] = held[n][w]
         /\ held[n][w] = held[1][w]
    /\ UNCHANGED vars

Next ==
    \/ \E n \in Nodes, w \in Windows :
         Adopt(n, w) \/ Revise(n, w) \/ Forget(n, w) \/ (\E v \in Values : Learn(n, w, v))
    \/ \E n, q \in Nodes, w \in Windows : Pass(n, q, w)
    \/ \E n, q \in Nodes : Search(n, q)
    \/ Finished

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ held \in [Nodes -> [Windows -> Values]]
    /\ rec \in [Nodes -> [Windows -> Values]]
    /\ inmem \in [Nodes -> [Windows -> BOOLEAN]]

\* A record holds the value its node held when it adopted or revised: never above what it holds.
RecordNeverAboveHeld ==
    \A n \in Nodes, w \in Windows :
        rec[n][w] # "none" => (rec[n][w] = held[n][w] \/ held[n][w] = "V" \/ rec[n][w] = "none")

\* Reachability (false on purpose): two nodes can come to different records of a window with the
\* same members, and a node can forget a window.
NeverApart ==
    \A w \in Windows :
        ~(rec[1][w] # "none" /\ rec[2][w] # "none" /\ rec[1][w] # rec[2][w] /\ ~inmem[1][w] /\ ~inmem[2][w])
NeverVoid == \A n \in Nodes, w \in Windows : held[n][w] # "V"
=============================================================================
