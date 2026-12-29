---------------------------- MODULE ServingLease ----------------------------
(***************************************************************************)
(* Which of two engines serves when each is on a machine of its own.      *)
(* Engines a and b and a witness w each hold a record: the term, who      *)
(* serves in it, and whether that one serves ALONE. An engine serves in   *)
(* its term while a yes of one of the other two has not run out, or when  *)
(* it is ALONE, which one of the other two must have written first. A yes *)
(* binds who gave it for Lv, counted from when it was asked; the one that *)
(* asked counts La, from when it sent. The other engine takes the next    *)
(* term with a yes: once its own yes has run out, or at once from the     *)
(* engine that served, which says it only when it serves no more. One    *)
(* that serves and finds its disk stuck may give its right up for good   *)
(* (Quit), while the other is heard and in step: it says that its run has *)
(* ended, and goes on answering.                                          *)
(*                                                                        *)
(* DiskStops = TRUE: the disk of either engine may stop taking writes     *)
(* between any two steps (Stick). Its record and its log then stay as     *)
(* they are, and it takes no step that would write one. It asks for ALONE *)
(* for silence only while its disk takes: in a program only once a trial  *)
(* write begun after the silence did has returned.                        *)
(*                                                                        *)
(* What is abstracted: a tick is a unit of every monotonic clock, and the *)
(* clock of one engine may lose one tick in Lv; a message may wait for    *)
(* any time; an answer goes with its connection, while a question that    *)
(* was given up, or whose link was cut, or whose engine ended, may still  *)
(* arrive (one such for each engine and voter). A voter that has judged a *)
(* newer question of that engine refuses it (Ticket: in the program each  *)
(* connection has a number from the voter, and no question of a lower one *)
(* is judged after a higher one). The log is a count of entries. There is *)
(* one session: the witness takes a beginning only when it has no record, *)
(* or again from the run it said yes to. Not here: the pause             *)
(* between the look at the clock and the sending of a frame (the          *)
(* display's rule), an old copy of a record that is put back, a wrong    *)
(* engine.                                                                *)
(*                                                                        *)
(* Past = TRUE: a person may order an engine past the rule (Order), when  *)
(* the other machine is off, twice in all and at either engine; one whose *)
(* engine ended for good is one that never comes back. An order writes its *)
(* own name, ALONE and the first term of a new generation, and asks nobody. *)
(* A generation is MaxT + 1 terms (in a program the high 40 bits of the   *)
(* term). ByClock: the later order has the later generation, whatever its *)
(* engine has heard (in a program it goes by the wall time and the engine's *)
(* number). FALSE: one above the generation it has heard. NoConfirmedLost *)
(* may fail by an order and by nothing else: what it leaves behind is taken *)
(* out of conf. After another start of its machine an engine is Gated: it *)
(* asks only for its own term and serves nothing until it has heard enough. *)
(* GateAll: every engine, and not only one whose record says that it serves *)
(* ALONE. ByEngine: only an answer of the other engine with a record counts, *)
(* and a higher record there that names that one is taken. FALSE: an answer *)
(* of either with no higher term counts. Yield: one that hears a record of *)
(* a later generation that names the other takes it, and a voter takes a  *)
(* question of a later generation whatever it holds for the other. Within a *)
(* generation nothing changes: one that serves ALONE may see a higher term *)
(* that names the other, whose yes was lost, and a late question that says *)
(* ALONE must not undo the ALONE of the other. The other is in step only  *)
(* with a record of the same generation, so one that has not taken an     *)
(* order's record ends no ALONE and gets no session. Mistake: an order is *)
(* given while the other engine is cut off and not off.                   *)
(*                                                                        *)
(* Prompt = TRUE: whatever can be done is done before the clock goes on,  *)
(* so SomebodyServes can be asked. Prompt = FALSE: everything may be late.*)
(* Stalls = TRUE: a question may be given up at any time, and one given   *)
(* up may come any number of ticks later. FALSE: questions are left over  *)
(* only by a cut link or an engine that ends, and come before the clock   *)
(* goes on or never; SomebodyServes is asked only so.                     *)
(* OneLate = TRUE: no question on its way is given up while another may   *)
(* still arrive late; cuts and ends may leave several. With FALSE the     *)
(* three large searches had not ended after five hours and a half.        *)
(* Barred, AckEntry, WaitAfterStart, RunNamed, BlankNo and Ticket each    *)
(* switch a rule off for the weakened variants, which must fail, as must  *)
(* one with Lv = La and a slow clock.                                     *)
(*                                                                        *)
(* Two faults are searched in parts, one for each unordered pair of the   *)
(* kinds in Kind (a kind with itself too): Only names the pair, and no    *)
(* fault of another kind happens, nor, of two kinds, one kind twice. No   *)
(* pair is left out: Fault is these five kinds and nothing else, and the  *)
(* faults of a run of at most two are of at most two kinds, so the run is *)
(* a run of the part that names them, in either order. Every run of a part *)
(* is a run of the whole, so the parts together are the whole.            *)
(*                                                                        *)
(* Run by tools/check_node_model.sh.                                      *)
(***************************************************************************)
EXTENDS Naturals, FiniteSets, TLC
CONSTANTS
    La,             \* ticks a yes is good for, counted by the engine that asked from its asking
    Lv,             \* ticks a yes binds the one that gave it
    MaxT,           \* the highest term
    MaxE,           \* controller entries
    MaxFaults,      \* links cut, machines cut off or lost and engines ended, in the whole run
    Only,           \* the kinds of fault that may happen: {} for any, else one kind or two different ones
    Prompt,         \* what can be done is done before a tick
    DarkMax,        \* the most ticks with nobody serving
    Barred,         \* an engine whose record says the other serves ALONE does not take over
    AckEntry,       \* an entry is confirmed only when the other engine has it, unless ALONE
    WaitAfterStart, \* one that starts again says no for Lv
    RunNamed,       \* the word that an engine has ended frees only from a yes to that run of it
    BlankNo,        \* one with no record says yes to nobody but the engine that serves
    Slow,           \* a clock may lose a tick
    Ticket,         \* a question older than one already judged of that engine is refused
    Stalls,         \* a question may be given up at any time and come ticks later
    OneLate,        \* and none on its way is given up while another may still arrive late
    FromBlank,      \* all three start with no record, and engine a begins the session
    Wiped,          \* those whose record may be lost with the machine
    Past,           \* a person may order an engine past the rule, and a machine's start gates its engine
    GateAll,        \* every engine is gated after its machine's start, not only one that is ALONE
    ByEngine,       \* only the other engine's answer ends the gate
    ByClock,        \* the generation of an order goes by when it is given
    Yield,          \* one that hears a newer record naming the other takes it
    Mistake,        \* the order may be given while the other is cut off and runs
    DiskStops       \* an engine's disk may stop taking writes at any time
Eng == {"a","b"}
Node == {"a","b","w"}
Oth(e) == IF e = "a" THEN "b" ELSE "a"
Voters(e) == {Oth(e), "w"}
L(x,y) == {x,y}
Links == {L("a","b"), L("a","w"), L("b","w")}
None == [ph |-> "none", left |-> 0, t |-> 0, alone |-> FALSE, enrol |-> FALSE]
Blank == [t |-> 0, h |-> "none", alone |-> FALSE]
NoLate == [t |-> 0, alone |-> FALSE, enrol |-> FALSE, run |-> 0]
VARIABLES
    rec,     \* what each has on its disk: the term, who serves, ALONE
    lease,   \* ticks an engine may still serve by the last yes
    prom,    \* ticks each is still bound by its last yes
    up, link,
    ch,      \* ch[e][v]: the one question of e to v on its way, or its yes on the way back
    faults,  \* n: how many have happened; of: which of the kinds in Only, when it names two
    log,     \* entries each engine has
    conf,    \* entries a controller was told are accepted
    dark,    \* ticks nobody has served
    slow,    \* ticks until a clock may lose one again
    run,     \* the run of each engine: every start is a new one
    on,      \* whether the engine's process runs; its supervisor is there while the machine is
    bound,   \* the run each last said yes to
    word,    \* word[e][v]: the run of e that ended, on its way from its supervisor to v
    late,    \* late[e][v]: a question of e to v that e waits for no more and that may still arrive
    stale,   \* whether an engine's machine has started again and nothing has been heard since
    ord,     \* the orders given
    dropped, \* whether an order left confirmed entries behind
    both,    \* 1 once time went on with two that serve and can talk
    quit,    \* whether an engine has given its right up, for as long as its process runs
    stuck    \* whether an engine's disk has stopped taking writes
past == <<stale, ord, dropped, both, quit, stuck>>
vars == <<rec, lease, prom, up, link, ch, faults, log, conf, dark, slow, run, on, bound, word, late,
          stale, ord, dropped, both, quit, stuck>>
Max(x,y) == IF x > y THEN x ELSE y
Dec(x) == IF x > 0 THEN x - 1 ELSE 0
Linked(x,y) == up[x] /\ up[y] /\ L(x,y) \in link
On(x) == IF x \in Eng THEN on[x] ELSE TRUE
Reach(x,y) == Linked(x,y) /\ On(x) /\ On(y)
Gated(e) == Past /\ stale[e] /\ (GateAll \/ (rec[e].h = e /\ rec[e].alone))
Serving(e) == up[e] /\ on[e] /\ ~quit[e] /\ rec[e].h = e /\ (rec[e].alone \/ lease[e] > 0) /\ ~Gated(e)

\* The question `c` of e as it is once e waits for it no more.
Left(c, e) == [t |-> c.t, alone |-> c.alone, enrol |-> c.enrol, run |-> run[e]]
\* Whether n can have r as its record: one whose disk takes nothing only the record it has.
Writes(n, r) == n \in Eng => (~stuck[n] \/ rec[n] = r)
\* The late questions when those of `gone` engine-voter pairs are waited for no more.
Leave(gone(_,_)) == [e \in Eng |-> [v \in Node |->
                       IF gone(e,v) /\ ch[e][v].ph = "to" THEN Left(ch[e][v], e) ELSE late[e][v]]]
NoneLate == [e \in Eng |-> [v \in Node |-> NoLate]]
\* A late question that may still be answered yes. The term of a record falls only when its machine is lost, and what
\* was on its way to that machine is lost with it, so one of a lower term than the record's never will be.
Live(e,v) == late[e][v].t > 0 /\ late[e][v].t >= rec[v].t

Init ==
  /\ rec = [n \in Node |-> IF FromBlank THEN Blank ELSE [t |-> 1, h |-> "a", alone |-> FALSE]]
  /\ lease = [a |-> IF FromBlank THEN 0 ELSE La, b |-> 0]
  /\ prom = [a |-> IF FromBlank THEN Lv ELSE 0, b |-> Lv, w |-> Lv]
  /\ up = [n \in Node |-> TRUE] /\ link = Links
  /\ ch = [e \in Eng |-> [v \in Node |-> None]]
  /\ faults = [n |-> 0, of |-> {}] /\ log = [e \in Eng |-> 0] /\ conf = 0 /\ dark = 0 /\ slow = 0
  /\ run = [e \in Eng |-> 1] /\ on = [e \in Eng |-> TRUE]
  /\ bound = IF FromBlank THEN [n \in Node |-> 0] ELSE [a |-> 0, b |-> 1, w |-> 1]
  /\ word = [e \in Eng |-> [v \in Node |-> 0]] /\ late = NoneLate
  /\ stale = [e \in Eng |-> FALSE] /\ ord = 0 /\ dropped = FALSE /\ both = 0
  /\ quit = [e \in Eng |-> FALSE]
  /\ stuck = [e \in Eng |-> FALSE]

\* The generation of a term: an order begins a later one.
Span == MaxT + 1
Gen(t) == t \div Span
\* Whether the record x of another says to e that an order gave the other the session.
Newer(e, x) == rec[e].h # "none" /\ x.h = Oth(e) /\ Gen(x.t) > Gen(rec[e].t)
\* Whether the record of the other engine names e, in the generation of e's own.
Names(e) == rec[Oth(e)].h = e /\ Gen(rec[Oth(e)].t) = Gen(rec[e].t)
\* The highest term asked for in the generation of e's record.
Top(e) == Gen(rec[e].t) * Span + MaxT
\* Whether v says yes to e's term t.
Yes(v, e, t, enrol) ==
  \/ Yield /\ rec[v].h = Oth(e) /\ Gen(t) > Gen(rec[v].t)
  \/ rec[v].h = "none" /\ (enrol \/ ~BlankNo)
  \/ rec[v].h = e /\ rec[v].t <= t
  \/ /\ rec[v].h = Oth(e) /\ rec[v].t < t
     /\ (rec[v].alone => ~Barred)
     /\ IF rec[v].h = v THEN ~Serving(v) ELSE prom[v] = 0

\* The one that holds the session asks v again; a higher term when v knows one.
Ask(e, v) ==
  /\ Reach(e,v) /\ ch[e][v].ph = "none" /\ rec[e].h = e /\ ~quit[e] /\ (rec[v].h = "none" => Serving(e))
  /\ Gated(e) => v = Oth(e)
  /\ \E t \in rec[e].t..Top(e), want \in BOOLEAN :
      /\ Gated(e) => t = rec[e].t
      /\ Yield => ~Newer(e, rec[v])   \* it takes that record instead
      /\ (rec[e].alone => want)
      /\ (want /\ ~rec[e].alone /\ ~(v \in Eng /\ rec[v].h = "none")) => ~stuck[e]
      /\ (rec[v].h = "none" /\ v \in Eng => want)   \* its log is lost as well
      /\ Prompt => /\ want = (rec[e].alone \/ \E x \in Voters(e) : \/ (~Reach(e,x) /\ ~stuck[e])
                                                                 \/ (x \in Eng /\ rec[x].h = "none"))
                   /\ t = (IF rec[v].h # e THEN Max(rec[e].t, rec[v].t + 1) ELSE Max(rec[e].t, rec[v].t))
                   /\ Yes(v, e, t, rec[v].h = "none")
                   /\ (lease[e] < La \/ rec[v] # [t |-> t, h |-> e, alone |-> want])
      /\ ch' = [ch EXCEPT ![e][v] = [ph |-> "to", left |-> La, t |-> t, alone |-> want,
                                     enrol |-> rec[v].h = "none"]]
  /\ UNCHANGED <<rec, lease, prom, up, link, faults, log, conf, dark, slow, run, on, bound, word, late>>

\* The other one asks for the session, and not while its log lacks a confirmed entry (in the program it
\* is not ready then). It may ask the engine that serves though its own yes to that one still binds it,
\* with that one's whole log: an ordered standby does.
Want(e, v) ==
  /\ Reach(e,v) /\ ch[e][v].ph = "none" /\ rec[e].h = Oth(e) /\ log[e] >= conf /\ ~Gated(e) /\ ~quit[e]
  /\ prom[e] = 0 \/ (v = Oth(e) /\ log[e] = log[Oth(e)])
  /\ Barred => ~rec[e].alone
  /\ \E t \in (rec[e].t+1)..Top(e) :
      /\ Prompt => t = Max(rec[e].t, rec[v].t) + 1 /\ Yes(v, e, t, FALSE)
      /\ ch' = [ch EXCEPT ![e][v] = [ph |-> "to", left |-> La, t |-> t, alone |-> FALSE, enrol |-> FALSE]]
  /\ UNCHANGED <<rec, lease, prom, up, link, faults, log, conf, dark, slow, run, on, bound, word, late>>

\* Engine a, started to serve with no record, asks the witness alone to take the session.
Begin ==
  /\ FromBlank /\ Reach("a","w") /\ ch["a"]["w"].ph = "none" /\ rec["a"].h = "none"
  /\ rec["w"].h = "none" \/ (rec["w"].h = "a" /\ bound["w"] = run["a"])
  /\ ch' = [ch EXCEPT !["a"]["w"] = [ph |-> "to", left |-> La, t |-> 1, alone |-> TRUE, enrol |-> TRUE]]
  /\ UNCHANGED <<rec, lease, prom, up, link, faults, log, conf, dark, slow, run, on, bound, word, late>>

\* What v does with a question of the run `r` of e that it says yes to.
Says(v, e, t, alone, r) ==
  /\ Writes(v, [t |-> t, h |-> e, alone |-> alone])
  /\ rec' = [rec EXCEPT ![v] = [t |-> t, h |-> e, alone |-> alone]]
  /\ prom' = [prom EXCEPT ![v] = Lv] /\ bound' = [bound EXCEPT ![v] = r]
  /\ lease' = IF v \in Eng THEN [lease EXCEPT ![v] = 0] ELSE lease

Arrive(e, v) ==
  /\ Reach(e,v) /\ ch[e][v].ph = "to"
  /\ IF Yes(v, e, ch[e][v].t, ch[e][v].enrol)
     THEN /\ Says(v, e, ch[e][v].t, ch[e][v].alone, run[e])
          /\ ch' = [ch EXCEPT ![e][v].ph = "back", ![e][v].enrol = FALSE]
     ELSE /\ ch' = [ch EXCEPT ![e][v] = None] /\ UNCHANGED <<rec, prom, lease, bound>>
  /\ late' = IF Ticket THEN [late EXCEPT ![e][v] = NoLate] ELSE late
  /\ UNCHANGED <<up, link, faults, log, conf, dark, slow, run, on, word>>

\* A question that its engine waits for no more arrives after all. Its answer goes nowhere.
Late(e, v) ==
  /\ Live(e,v) /\ up[v] /\ On(v)
  /\ IF Yes(v, e, late[e][v].t, late[e][v].enrol)
     THEN Says(v, e, late[e][v].t, late[e][v].alone, late[e][v].run)
     ELSE UNCHANGED <<rec, prom, lease, bound>>
  /\ late' = [late EXCEPT ![e][v] = NoLate]
  /\ UNCHANGED <<up, link, ch, faults, log, conf, dark, slow, run, on, word>>

GiveUp(e, v) ==
  /\ Stalls /\ ch[e][v].ph # "none"
  /\ (OneLate /\ ch[e][v].ph = "to") => \A x \in Eng, y \in Node : ~Live(x,y)
  /\ LET this(x,y) == x = e /\ y = v IN late' = Leave(this)
  /\ ch' = [ch EXCEPT ![e][v] = None]
  /\ UNCHANGED <<rec, lease, prom, up, link, faults, log, conf, dark, slow, run, on, bound, word>>

Back(e, v) ==
  /\ Reach(e,v) /\ ch[e][v].ph = "back"
  /\ LET m == ch[e][v]
         holds == rec[e].h = e /\ m.t >= rec[e].t /\ ~quit[e]
         takes == rec[e].h = Oth(e) /\ m.t > rec[e].t /\ m.left > 0 /\ ~quit[e]
                  /\ (rec[e].h = v \/ (prom[e] = 0 /\ (Barred => ~rec[e].alone)))
         begins == rec[e].h = "none"    \* only Begin asks without a record
     IN IF holds \/ takes \/ begins
        THEN /\ Writes(e, [t |-> m.t, h |-> e, alone |-> (holds /\ rec[e].alone) \/ m.alone])
             /\ rec' = [rec EXCEPT ![e] = [t |-> m.t, h |-> e,
                          alone |-> (holds /\ rec[e].alone) \/ m.alone]]
             /\ lease' = [lease EXCEPT ![e] = Max(@, m.left)]
        ELSE UNCHANGED <<rec, lease>>
  /\ ch' = [ch EXCEPT ![e][v] = None]
  /\ UNCHANGED <<prom, up, link, faults, log, conf, dark, slow, run, on, bound, word, late>>

\* The end of ALONE: the other is in step again.
Pair(e) ==
  /\ Serving(e) /\ rec[e].alone /\ lease[e] > 0 /\ Reach(e, Oth(e)) /\ Names(e)
  /\ log[Oth(e)] = log[e]
  /\ Prompt => Reach(e,"w") /\ rec["w"].h = e /\ \A v \in Voters(e) : ch[e][v].ph = "none"
  /\ \A v \in Voters(e) : ~ch[e][v].alone
  /\ ~stuck[e]
  /\ rec' = [rec EXCEPT ![e].alone = FALSE]
  /\ UNCHANGED <<lease, prom, up, link, ch, faults, log, conf, dark, slow, run, on, bound, word, late>>

\* The answer of v, yes or no, has a record of an order that gave the other the session: e takes it.
Learn(e, v) ==
  /\ Yield /\ Reach(e,v) /\ Newer(e, rec[v]) /\ Writes(e, rec[v])
  /\ rec' = [rec EXCEPT ![e] = rec[v]] /\ lease' = [lease EXCEPT ![e] = 0]
  /\ UNCHANGED <<prom, up, link, ch, faults, log, conf, dark, slow, run, on, bound, word, late>>

\* The gate ends on an answer of v.
Clear(e, v) ==
  /\ Past /\ stale[e] /\ Reach(e,v) /\ (ByEngine => v = Oth(e))
  /\ IF ByEngine THEN rec[v].h # "none" ELSE rec[v].t <= rec[e].t
  /\ IF ByEngine /\ rec[e].h # "none" /\ rec[v].h = Oth(e) /\ rec[v].t > rec[e].t
     THEN Writes(e, rec[v]) /\ rec' = [rec EXCEPT ![e] = rec[v]] /\ lease' = [lease EXCEPT ![e] = 0]
     ELSE UNCHANGED <<rec, lease>>
  /\ stale' = [stale EXCEPT ![e] = FALSE]
  /\ UNCHANGED <<prom, up, link, ch, faults, log, conf, dark, slow, run, on, bound, word, late, ord, dropped, both, quit, stuck>>

\* A person's order past the rule, at the machine of e.
Order(e) ==
  /\ Past /\ ord < 2 /\ up[e] /\ on[e] /\ ~Serving(e) /\ rec[e].h # "none" /\ ~quit[e] /\ ~stuck[e]
  /\ IF Mistake THEN ~Reach(e, Oth(e)) ELSE ~up[Oth(e)]
  /\ LET g == IF ByClock THEN ord + 1 ELSE Gen(rec[e].t) + 1
     IN rec' = [rec EXCEPT ![e] = [t |-> g * Span + 1, h |-> e, alone |-> TRUE]]
  /\ lease' = [lease EXCEPT ![e] = 0] /\ stale' = [stale EXCEPT ![e] = FALSE]
  /\ ord' = ord + 1
  /\ dropped' = (dropped \/ log[e] < conf)
  /\ conf' = IF log[e] < conf THEN log[e] ELSE conf
  /\ UNCHANGED <<prom, up, link, ch, faults, log, dark, slow, run, on, bound, word, late, both, quit, stuck>>

\* An ordered switch.
Hand(e) ==
  /\ Serving(e) /\ ~stuck[e] /\ Reach(e, Oth(e)) /\ rec[e].t < Top(e) /\ log[Oth(e)] = log[e] /\ Names(e)
  /\ ch[Oth(e)][e].ph = "none" /\ ~Prompt
  /\ rec' = [rec EXCEPT ![e] = [t |-> rec[e].t + 1, h |-> Oth(e), alone |-> FALSE]]
  /\ lease' = [lease EXCEPT ![e] = 0] /\ prom' = [prom EXCEPT ![e] = Lv]
  /\ bound' = [bound EXCEPT ![e] = run[Oth(e)]]
  /\ ch' = [ch EXCEPT ![Oth(e)][e] = [ph |-> "back", left |-> La, t |-> rec[e].t + 1, alone |-> FALSE,
                                              enrol |-> FALSE],
                      ![e] = [v \in Node |-> None]]
  /\ LET mine(x,y) == x = e IN
        late' = IF Ticket THEN [Leave(mine) EXCEPT ![Oth(e)][e] = NoLate] ELSE Leave(mine)
  /\ UNCHANGED <<up, link, faults, log, conf, dark, slow, run, on, word>>

Write(e) == /\ Serving(e) /\ ~stuck[e] /\ log[e] < MaxE /\ log[e] = conf
            /\ log' = [log EXCEPT ![e] = @ + 1]
            /\ UNCHANGED <<rec, lease, prom, up, link, ch, faults, conf, dark, slow, run, on, bound, word, late>>
Copy(e) == /\ ~stuck[e] /\ Reach(e, Oth(e)) /\ rec[e].h = Oth(e) /\ rec[Oth(e)].h = Oth(e) /\ log[e] # log[Oth(e)]
           /\ log' = [log EXCEPT ![e] = log[Oth(e)]]
           /\ UNCHANGED <<rec, lease, prom, up, link, ch, faults, conf, dark, slow, run, on, bound, word, late>>
Confirm(e) == /\ Serving(e) /\ log[e] > conf
              /\ rec[e].alone \/ ~AckEntry \/ (Reach(e, Oth(e)) /\ rec[Oth(e)].h = e /\ log[Oth(e)] >= log[e])
              /\ conf' = log[e]
              /\ UNCHANGED <<rec, lease, prom, up, link, ch, faults, log, dark, slow, run, on, bound, word, late>>

Drop(S) == [e \in Eng |-> [v \in Node |-> IF L(e,v) \in S THEN None ELSE ch[e][v]]]
Down(S) == /\ link' = link \ S /\ ch' = Drop(S)
           /\ LET cut(x,y) == L(x,y) \in S IN late' = Leave(cut)
           /\ UNCHANGED <<rec, lease, prom, up, log, conf, dark, slow, run, on, bound, word, quit>>
Crash(n, lost) ==
  /\ up[n] /\ (lost => n \in Wiped)
  /\ up' = [up EXCEPT ![n] = FALSE]
  /\ rec' = IF lost THEN [rec EXCEPT ![n] = Blank] ELSE rec
  /\ log' = IF lost /\ n \in Eng THEN [log EXCEPT ![n] = 0] ELSE log
  /\ lease' = IF n \in Eng THEN [lease EXCEPT ![n] = 0] ELSE lease
  /\ quit' = IF n \in Eng THEN [quit EXCEPT ![n] = FALSE] ELSE quit
  /\ ch' = Drop({l \in Links : n \in l})
  \* What it had asked may still arrive; what was on its way to it is gone with it.
  /\ LET its(x,y) == x = n IN
        late' = [e \in Eng |-> [v \in Node |-> IF v = n THEN NoLate ELSE Leave(its)[e][v]]]
  /\ word' = [e \in Eng |-> [v \in Node |-> IF n \in {e,v} THEN 0 ELSE word[e][v]]]
  /\ UNCHANGED <<prom, link, conf, dark, slow, run, on, bound>>
\* The process of an engine ends, by itself or by its supervisor, which says so to the other two.
End(e) ==
  /\ up[e] /\ on[e]
  /\ on' = [on EXCEPT ![e] = FALSE] /\ lease' = [lease EXCEPT ![e] = 0]
  /\ quit' = [quit EXCEPT ![e] = FALSE]
  /\ word' = [word EXCEPT ![e] = [v \in Node |-> IF v = e THEN 0 ELSE run[e]]]
  /\ ch' = [x \in Eng |-> [v \in Node |-> IF e \in {x,v} THEN None ELSE ch[x][v]]]
  /\ LET its(x,y) == x = e IN
        late' = [x \in Eng |-> [v \in Node |-> IF v = e THEN NoLate ELSE Leave(its)[x][v]]]
  /\ UNCHANGED <<rec, prom, up, link, log, conf, dark, slow, run, bound>>
Hear(e, v) ==
  /\ Linked(e,v) /\ On(v) /\ word[e][v] > 0
  /\ prom' = IF rec[v].h = e /\ (bound[v] = word[e][v] \/ ~RunNamed) THEN [prom EXCEPT ![v] = 0] ELSE prom
  /\ word' = [word EXCEPT ![e][v] = 0]
  /\ UNCHANGED <<rec, lease, up, link, ch, faults, log, conf, dark, slow, run, on, bound, late>>
\* The disk of the engine that serves takes nothing: it gives its right up for as long as it runs, while the
\* other is heard and in step and neither record says ALONE. It goes on answering, and says yes to the other
\* as one that serves no more.
Quit(e) ==
  /\ Serving(e) /\ ~rec[e].alone /\ Reach(e, Oth(e)) /\ Names(e) /\ ~rec[Oth(e)].alone
  /\ quit' = [quit EXCEPT ![e] = TRUE] /\ lease' = [lease EXCEPT ![e] = 0]
  \* It says that its run has ended, as a supervisor does of one whose process has.
  /\ word' = [word EXCEPT ![e] = [v \in Node |-> IF v = e THEN 0 ELSE run[e]]]
  /\ UNCHANGED <<rec, prom, up, link, ch, log, conf, dark, slow, run, on, bound, late>>
\* The kinds of fault: one link cut, a machine cut off, a machine that stops and keeps its record, one that loses
\* it, an engine that ends; or one whose disk is stuck gives up, which is counted as its end.
Kind == {"link", "cut", "stop", "lose", "end"}
ASSUME Only \subseteq Kind /\ Cardinality(Only) <= 2
\* A fault of kind k may happen, and is counted.
Count(k) ==
  /\ faults.n < MaxFaults /\ (Only = {} \/ k \in Only) /\ k \notin faults.of
  /\ faults' = [n |-> faults.n + 1, of |-> IF Cardinality(Only) = 2 THEN faults.of \cup {k} ELSE {}]
Fault == \/ Count("link") /\ \E l \in link : Down({l})
         \/ Count("cut") /\ \E n \in Node : {l \in link : n \in l} # {} /\ Down({l \in Links : n \in l})
         \/ Count("stop") /\ \E n \in Node : Crash(n, FALSE)
         \/ Count("lose") /\ \E n \in Node : Crash(n, TRUE)
         \/ Count("end") /\ \E e \in Eng : End(e) \/ Quit(e)
Starts(n) == /\ prom' = [prom EXCEPT ![n] = IF WaitAfterStart THEN Lv ELSE 0]
             /\ bound' = [bound EXCEPT ![n] = 0]
             /\ run' = IF n \in Eng THEN [run EXCEPT ![n] = @ + 1] ELSE run
             /\ on' = IF n \in Eng THEN [on EXCEPT ![n] = TRUE] ELSE on
Mend == \/ \E l \in Links \ link : /\ link' = link \cup {l}
             /\ UNCHANGED <<rec, lease, prom, up, ch, faults, log, conf, dark, slow, run, on, bound, word, late>>
        \/ \E n \in Node : /\ ~up[n] /\ up' = [up EXCEPT ![n] = TRUE] /\ Starts(n)
             /\ UNCHANGED <<rec, lease, link, ch, faults, log, conf, dark, slow, word, late>>
        \/ \E e \in Eng : /\ up[e] /\ ~on[e] /\ Starts(e)
             /\ UNCHANGED <<rec, lease, up, link, ch, faults, log, conf, dark, slow, word, late>>

Step == \/ Begin
        \/ \E e \in Eng : \/ \E v \in Voters(e) : Ask(e,v) \/ Want(e,v) \/ Arrive(e,v) \/ Back(e,v) \/ Hear(e,v)
                                                \/ Learn(e,v)
                          \/ Pair(e) \/ Hand(e) \/ Copy(e) \/ Confirm(e)
Work == \/ Step /\ UNCHANGED past
        \/ \E e \in Eng : \E v \in Voters(e) : Clear(e,v)
\* One second. The clock of one engine may lose one second in Lv against the others.
Tick ==
  /\ Prompt => ~ENABLED Work
  /\ \E s \in {"none"} \cup (IF Slow /\ slow = 0 THEN Eng ELSE {}) :
      /\ lease' = [e \in Eng |-> IF e = s THEN lease[e] ELSE Dec(lease[e])]
      /\ ch' = [e \in Eng |-> [v \in Node |-> IF e = s THEN ch[e][v] ELSE [ch[e][v] EXCEPT !.left = Dec(@)]]]
      /\ slow' = IF s = "none" THEN Dec(slow) ELSE Lv - 1
  /\ late' = IF Stalls THEN [e \in Eng |-> [v \in Node |-> IF Live(e,v) THEN late[e][v] ELSE NoLate]] ELSE NoneLate
  /\ prom' = [n \in Node |-> Dec(prom[n])]
  /\ both' = IF Mistake /\ Serving("a") /\ Serving("b") /\ Reach("a","b") THEN 1 ELSE both
  /\ dark' = IF ~Prompt \/ \E e \in Eng : Serving(e) THEN 0 ELSE IF dark < 9 THEN dark + 1 ELSE dark
  /\ UNCHANGED <<rec, up, link, faults, log, conf, run, on, bound, word, stale, ord, dropped, quit, stuck>>
\* The disk of an engine takes no more writes, at any point.
Stick(e) == /\ DiskStops /\ ~stuck[e] /\ stuck' = [stuck EXCEPT ![e] = TRUE]
            /\ UNCHANGED <<rec, lease, prom, up, link, ch, faults, log, conf, dark, slow, run, on, bound, word, late,
                           stale, ord, dropped, both, quit>>
Next == \/ Work
        \/ \E e \in Eng : Stick(e)
        \/ (\E e \in Eng : Write(e) \/ \E v \in Voters(e) : Late(e,v) \/ GiveUp(e,v)) /\ UNCHANGED past
        \/ /\ Fault /\ UNCHANGED <<ord, dropped, both, stuck>>
           /\ stale' = IF Past THEN [e \in Eng |-> stale[e] \/ (up[e] /\ ~up'[e])] ELSE stale
        \/ Mend /\ UNCHANGED past
        \/ \E e \in Eng : Order(e)
        \/ Tick
Spec == Init /\ [][Next]_vars

OneServes == ~(Serving("a") /\ Serving("b"))
NoConfirmedLost == \A e \in Eng : Serving(e) => log[e] >= conf
SomebodyServes == dark <= DarkMax
\* A reach check: one that serves ALONE may be behind a higher term that names the other, whose yes was
\* lost. So a higher term alone is no reason to give up.
AloneNeverBehind == \A e \in Eng : Serving(e) /\ rec[e].alone =>
                       \A v \in Voters(e) : ~(rec[v].h = Oth(e) /\ rec[v].t > rec[e].t)
BothEnd == both = 0
NeverOrdered == ord = 0
NeverOrderedTwice == ord < 2
NeverLostByOrder == ~dropped
NeverTakesOver == ~Serving("b")
NeverTakenFromQuit == ~(quit["a"] /\ Serving("b"))
NeverTakenFromStuck == ~(stuck["a"] /\ Serving("b"))
NeverAlone == ~(Serving("a") /\ rec["a"].alone)
\* For the reach checks of a part: its first fault happens, and its second.
NeverOne == faults.n < 1
NeverBoth == faults.n < 2
=============================================================================
