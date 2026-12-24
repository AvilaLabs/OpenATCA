---------------------------- MODULE ServingLease ----------------------------
(***************************************************************************)
(* Which of two engines serves when each is on a machine of its own.      *)
(* Engines a and b and a witness w each hold a record: the term, who      *)
(* serves in it, and whether that one serves ALONE. An engine serves in   *)
(* its term while a yes of one of the other two has not run out, or when  *)
(* it is ALONE, which one of the other two must have written first. A yes *)
(* binds who gave it for Lv, counted from when it was asked; the one that *)
(* asked counts La, from when it sent. The other engine takes the next    *)
(* term with a yes, once its own has run out.                             *)
(*                                                                        *)
(* What is abstracted: a tick is a unit of every monotonic clock, and the *)
(* clock of one engine may lose one tick in Lv; a message may wait for    *)
(* any time and goes with its connection; the log is a count of entries;  *)
(* a question of a run that has ended is lost. Not here: the pause        *)
(* between the look at the clock and the sending of a frame (the          *)
(* display's rule), an old copy of a record that is put back, an order    *)
(* that goes past the rule, a wrong engine.                               *)
(*                                                                        *)
(* Prompt = TRUE: whatever can be done is done before the clock goes on,  *)
(* so SomebodyServes can be asked. Prompt = FALSE: everything may be late.*)
(* Barred, AckEntry, WaitAfterStart, RunNamed and BlankNo each switch a   *)
(* rule off for the weakened variants, which must fail, as must one with  *)
(* Lv = La and a slow clock.                                              *)
(*                                                                        *)
(* Run by tools/check_node_model.sh.                                      *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC
CONSTANTS
    La,             \* ticks a yes is good for, counted by the engine that asked from its asking
    Lv,             \* ticks a yes binds the one that gave it
    MaxT,           \* the highest term
    MaxE,           \* controller entries
    MaxFaults,      \* links cut, machines cut off and machines lost, in the whole run
    Prompt,         \* what can be done is done before a tick
    DarkMax,        \* the most ticks with nobody serving
    Barred,         \* an engine whose record says the other serves ALONE does not take over
    AckEntry,       \* an entry is confirmed only when the other engine has it, unless ALONE
    WaitAfterStart, \* one that starts again says no for Lv
    RunNamed,       \* the word that an engine has ended frees only from a yes to that run of it
    BlankNo,        \* one with no record says yes to nobody but the engine that serves
    Slow,           \* a clock may lose a tick
    Wiped           \* those whose record may be lost with the machine
Eng == {"a","b"}
Node == {"a","b","w"}
Oth(e) == IF e = "a" THEN "b" ELSE "a"
Voters(e) == {Oth(e), "w"}
L(x,y) == {x,y}
Links == {L("a","b"), L("a","w"), L("b","w")}
None == [ph |-> "none", left |-> 0, t |-> 0, alone |-> FALSE, enrol |-> FALSE]
Blank == [t |-> 0, h |-> "none", alone |-> FALSE]
VARIABLES
    rec,     \* what each has on its disk: the term, who serves, ALONE
    lease,   \* ticks an engine may still serve by the last yes
    prom,    \* ticks each is still bound by its last yes
    up, link,
    ch,      \* ch[e][v]: the one question of e to v on its way, or its yes on the way back
    faults,
    log,     \* entries each engine has
    conf,    \* entries a controller was told are accepted
    dark,    \* ticks nobody has served
    slow,    \* ticks until a clock may lose one again
    run,     \* the run of each engine: every start is a new one
    on,      \* whether the engine's process runs; its supervisor is there while the machine is
    bound,   \* the run each last said yes to
    word     \* word[e][v]: the run of e that ended, on its way from its supervisor to v
vars == <<rec, lease, prom, up, link, ch, faults, log, conf, dark, slow, run, on, bound, word>>
Max(x,y) == IF x > y THEN x ELSE y
Dec(x) == IF x > 0 THEN x - 1 ELSE 0
Linked(x,y) == up[x] /\ up[y] /\ L(x,y) \in link
On(x) == IF x \in Eng THEN on[x] ELSE TRUE
Reach(x,y) == Linked(x,y) /\ On(x) /\ On(y)
Serving(e) == up[e] /\ on[e] /\ rec[e].h = e /\ (rec[e].alone \/ lease[e] > 0)

Init ==
  /\ rec = [n \in Node |-> [t |-> 1, h |-> "a", alone |-> FALSE]]
  /\ lease = [a |-> La, b |-> 0] /\ prom = [a |-> 0, b |-> Lv, w |-> Lv]
  /\ up = [n \in Node |-> TRUE] /\ link = Links
  /\ ch = [e \in Eng |-> [v \in Node |-> None]]
  /\ faults = 0 /\ log = [e \in Eng |-> 0] /\ conf = 0 /\ dark = 0 /\ slow = 0
  /\ run = [e \in Eng |-> 1] /\ on = [e \in Eng |-> TRUE] /\ bound = [a |-> 0, b |-> 1, w |-> 1]
  /\ word = [e \in Eng |-> [v \in Node |-> 0]]

\* Whether v says yes to e's term t.
Yes(v, e, t, enrol) ==
  \/ rec[v].h = "none" /\ (enrol \/ ~BlankNo)
  \/ rec[v].h = e /\ rec[v].t <= t
  \/ /\ rec[v].h = Oth(e) /\ rec[v].t < t
     /\ (rec[v].alone => ~Barred)
     /\ IF rec[v].h = v THEN ~Serving(v) ELSE prom[v] = 0

\* The one that holds the session asks v again; a higher term when v knows one.
Ask(e, v) ==
  /\ Reach(e,v) /\ ch[e][v].ph = "none" /\ rec[e].h = e /\ (rec[v].h = "none" => Serving(e))
  /\ \E t \in rec[e].t..MaxT, want \in BOOLEAN :
      /\ (rec[e].alone => want)
      /\ (rec[v].h = "none" /\ v \in Eng => want)   \* its log is lost as well
      /\ Prompt => /\ want = (rec[e].alone \/ \E x \in Voters(e) : ~Reach(e,x) \/ (x \in Eng /\ rec[x].h = "none"))
                   /\ t = (IF rec[v].h # e THEN Max(rec[e].t, rec[v].t + 1) ELSE Max(rec[e].t, rec[v].t))
                   /\ Yes(v, e, t, rec[v].h = "none")
                   /\ (lease[e] < La \/ rec[v] # [t |-> t, h |-> e, alone |-> want])
      /\ ch' = [ch EXCEPT ![e][v] = [ph |-> "to", left |-> La, t |-> t, alone |-> want,
                                     enrol |-> rec[v].h = "none"]]
  /\ UNCHANGED <<rec, lease, prom, up, link, faults, log, conf, dark, slow, run, on, bound, word>>

\* The other one asks for the session.
Want(e, v) ==
  /\ Reach(e,v) /\ ch[e][v].ph = "none" /\ rec[e].h = Oth(e)
  /\ prom[e] = 0 /\ (Barred => ~rec[e].alone)
  /\ \E t \in (rec[e].t+1)..MaxT :
      /\ Prompt => t = Max(rec[e].t, rec[v].t) + 1 /\ Yes(v, e, t, FALSE)
      /\ ch' = [ch EXCEPT ![e][v] = [ph |-> "to", left |-> La, t |-> t, alone |-> FALSE, enrol |-> FALSE]]
  /\ UNCHANGED <<rec, lease, prom, up, link, faults, log, conf, dark, slow, run, on, bound, word>>

Arrive(e, v) ==
  /\ Reach(e,v) /\ ch[e][v].ph = "to"
  /\ IF Yes(v, e, ch[e][v].t, ch[e][v].enrol)
     THEN /\ rec' = [rec EXCEPT ![v] = [t |-> ch[e][v].t, h |-> e, alone |-> ch[e][v].alone]]
          /\ prom' = [prom EXCEPT ![v] = Lv] /\ bound' = [bound EXCEPT ![v] = run[e]]
          /\ lease' = IF v \in Eng THEN [lease EXCEPT ![v] = 0] ELSE lease
          /\ ch' = [ch EXCEPT ![e][v].ph = "back", ![e][v].enrol = FALSE]
     ELSE /\ ch' = [ch EXCEPT ![e][v] = None] /\ UNCHANGED <<rec, prom, lease, bound>>
  /\ UNCHANGED <<up, link, faults, log, conf, dark, slow, run, on, word>>

Back(e, v) ==
  /\ Reach(e,v) /\ ch[e][v].ph = "back"
  /\ LET m == ch[e][v]
         holds == rec[e].h = e /\ m.t >= rec[e].t
         takes == rec[e].h # e /\ m.t > rec[e].t /\ m.left > 0
                  /\ (rec[e].h = v \/ (prom[e] = 0 /\ (Barred => ~rec[e].alone)))
     IN IF holds \/ takes
        THEN /\ rec' = [rec EXCEPT ![e] = [t |-> m.t, h |-> e,
                          alone |-> (holds /\ rec[e].alone) \/ m.alone]]
             /\ lease' = [lease EXCEPT ![e] = Max(@, m.left)]
        ELSE UNCHANGED <<rec, lease>>
  /\ ch' = [ch EXCEPT ![e][v] = None]
  /\ UNCHANGED <<prom, up, link, faults, log, conf, dark, slow, run, on, bound, word>>

\* The end of ALONE: the other is in step again.
Pair(e) ==
  /\ Serving(e) /\ rec[e].alone /\ lease[e] > 0 /\ Reach(e, Oth(e)) /\ rec[Oth(e)].h = e
  /\ log[Oth(e)] = log[e]
  /\ Prompt => Reach(e,"w") /\ rec["w"].h = e /\ \A v \in Voters(e) : ch[e][v].ph = "none"
  /\ \A v \in Voters(e) : ~ch[e][v].alone
  /\ rec' = [rec EXCEPT ![e].alone = FALSE]
  /\ UNCHANGED <<lease, prom, up, link, ch, faults, log, conf, dark, slow, run, on, bound, word>>

\* An ordered switch.
Hand(e) ==
  /\ Serving(e) /\ Reach(e, Oth(e)) /\ rec[e].t < MaxT /\ log[Oth(e)] = log[e] /\ rec[Oth(e)].h = e
  /\ ch[Oth(e)][e].ph = "none" /\ ~Prompt
  /\ rec' = [rec EXCEPT ![e] = [t |-> rec[e].t + 1, h |-> Oth(e), alone |-> FALSE]]
  /\ lease' = [lease EXCEPT ![e] = 0] /\ prom' = [prom EXCEPT ![e] = Lv]
  /\ bound' = [bound EXCEPT ![e] = run[Oth(e)]]
  /\ ch' = [ch EXCEPT ![Oth(e)][e] = [ph |-> "back", left |-> La, t |-> rec[e].t + 1, alone |-> FALSE,
                                              enrol |-> FALSE],
                      ![e] = [v \in Node |-> None]]
  /\ UNCHANGED <<up, link, faults, log, conf, dark, slow, run, on, word>>

Write(e) == /\ Serving(e) /\ log[e] < MaxE /\ log[e] = conf
            /\ log' = [log EXCEPT ![e] = @ + 1]
            /\ UNCHANGED <<rec, lease, prom, up, link, ch, faults, conf, dark, slow, run, on, bound, word>>
Copy(e) == /\ Reach(e, Oth(e)) /\ rec[e].h = Oth(e) /\ rec[Oth(e)].h = Oth(e) /\ log[e] # log[Oth(e)]
           /\ log' = [log EXCEPT ![e] = log[Oth(e)]]
           /\ UNCHANGED <<rec, lease, prom, up, link, ch, faults, conf, dark, slow, run, on, bound, word>>
Confirm(e) == /\ Serving(e) /\ log[e] > conf
              /\ rec[e].alone \/ ~AckEntry \/ (Reach(e, Oth(e)) /\ rec[Oth(e)].h = e /\ log[Oth(e)] >= log[e])
              /\ conf' = log[e]
              /\ UNCHANGED <<rec, lease, prom, up, link, ch, faults, log, dark, slow, run, on, bound, word>>

Drop(S) == [e \in Eng |-> [v \in Node |-> IF L(e,v) \in S THEN None ELSE ch[e][v]]]
Down(S) == /\ link' = link \ S /\ ch' = Drop(S) /\ faults' = faults + 1
           /\ UNCHANGED <<rec, lease, prom, up, log, conf, dark, slow, run, on, bound, word>>
Crash(n, lost) ==
  /\ up[n] /\ (lost => n \in Wiped)
  /\ up' = [up EXCEPT ![n] = FALSE] /\ faults' = faults + 1
  /\ rec' = IF lost THEN [rec EXCEPT ![n] = Blank] ELSE rec
  /\ log' = IF lost /\ n \in Eng THEN [log EXCEPT ![n] = 0] ELSE log
  /\ lease' = IF n \in Eng THEN [lease EXCEPT ![n] = 0] ELSE lease
  /\ ch' = Drop({l \in Links : n \in l})
  /\ word' = [e \in Eng |-> [v \in Node |-> IF n \in {e,v} THEN 0 ELSE word[e][v]]]
  /\ UNCHANGED <<prom, link, conf, dark, slow, run, on, bound>>
\* The process of an engine ends, by itself or by its supervisor, which says so to the other two.
End(e) ==
  /\ up[e] /\ on[e] /\ faults' = faults + 1
  /\ on' = [on EXCEPT ![e] = FALSE] /\ lease' = [lease EXCEPT ![e] = 0]
  /\ word' = [word EXCEPT ![e] = [v \in Node |-> IF v = e THEN 0 ELSE run[e]]]
  /\ ch' = [x \in Eng |-> [v \in Node |-> IF e \in {x,v} THEN None ELSE ch[x][v]]]
  /\ UNCHANGED <<rec, prom, up, link, log, conf, dark, slow, run, bound>>
Hear(e, v) ==
  /\ Linked(e,v) /\ On(v) /\ word[e][v] > 0
  /\ prom' = IF rec[v].h = e /\ (bound[v] = word[e][v] \/ ~RunNamed) THEN [prom EXCEPT ![v] = 0] ELSE prom
  /\ word' = [word EXCEPT ![e][v] = 0]
  /\ UNCHANGED <<rec, lease, up, link, ch, faults, log, conf, dark, slow, run, on, bound>>
Fault == /\ faults < MaxFaults
         /\ \/ \E l \in link : Down({l})
            \/ \E n \in Node : {l \in link : n \in l} # {} /\ Down({l \in Links : n \in l})
            \/ \E n \in Node, lost \in BOOLEAN : Crash(n, lost)
            \/ \E e \in Eng : End(e)
Starts(n) == /\ prom' = [prom EXCEPT ![n] = IF WaitAfterStart THEN Lv ELSE 0]
             /\ bound' = [bound EXCEPT ![n] = 0]
             /\ run' = IF n \in Eng THEN [run EXCEPT ![n] = @ + 1] ELSE run
             /\ on' = IF n \in Eng THEN [on EXCEPT ![n] = TRUE] ELSE on
Mend == \/ \E l \in Links \ link : /\ link' = link \cup {l}
             /\ UNCHANGED <<rec, lease, prom, up, ch, faults, log, conf, dark, slow, run, on, bound, word>>
        \/ \E n \in Node : /\ ~up[n] /\ up' = [up EXCEPT ![n] = TRUE] /\ Starts(n)
             /\ UNCHANGED <<rec, lease, link, ch, faults, log, conf, dark, slow, word>>
        \/ \E e \in Eng : /\ up[e] /\ ~on[e] /\ Starts(e)
             /\ UNCHANGED <<rec, lease, up, link, ch, faults, log, conf, dark, slow, word>>

Work == \/ \E e \in Eng : \/ \E v \in Voters(e) : Ask(e,v) \/ Want(e,v) \/ Arrive(e,v) \/ Back(e,v) \/ Hear(e,v)
                          \/ Pair(e) \/ Hand(e) \/ Copy(e) \/ Confirm(e)
\* One second. The clock of one engine may lose one second in Lv against the others.
Tick ==
  /\ Prompt => ~ENABLED Work
  /\ \E s \in {"none"} \cup (IF Slow /\ slow = 0 THEN Eng ELSE {}) :
      /\ lease' = [e \in Eng |-> IF e = s THEN lease[e] ELSE Dec(lease[e])]
      /\ ch' = [e \in Eng |-> [v \in Node |-> IF e = s THEN ch[e][v] ELSE [ch[e][v] EXCEPT !.left = Dec(@)]]]
      /\ slow' = IF s = "none" THEN Dec(slow) ELSE Lv - 1
  /\ prom' = [n \in Node |-> Dec(prom[n])]
  /\ dark' = IF ~Prompt \/ \E e \in Eng : Serving(e) THEN 0 ELSE IF dark < 9 THEN dark + 1 ELSE dark
  /\ UNCHANGED <<rec, up, link, faults, log, conf, run, on, bound, word>>
Next == Work \/ (\E e \in Eng : Write(e)) \/ Fault \/ Mend \/ Tick
Spec == Init /\ [][Next]_vars

OneServes == ~(Serving("a") /\ Serving("b"))
NoConfirmedLost == \A e \in Eng : Serving(e) => log[e] >= conf
SomebodyServes == dark <= DarkMax
NeverTakesOver == ~Serving("b")
NeverAlone == ~(Serving("a") /\ rec["a"].alone)
=============================================================================
