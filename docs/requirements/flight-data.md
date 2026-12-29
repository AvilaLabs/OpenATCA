# Flight data

## M4 flight data: the per-flight record (oa-flight, oa-flight-sfdps)

- **OA-FLT-001** A flight is keyed by its GUFI, or by the TFMS key (callsign, departure, arrival) where a source has no GUFI; a
  key with a missing part (a zero GUFI, an empty callsign, departure or arrival, or a GUFI key carrying TFMS parts) is refused
  as a bad key; one key is one flight and a GUFI flight is never a TFMS flight.
- **OA-FLT-002** The assigned, interim and requested altitudes are separate fields. Each holds a form: one altitude, VFR on top
  plus an altitude, VFR with no number, a block (assigned only), an altitude at a named fix (assigned only), or explicitly none
  (interim only). A form the field cannot hold, an out-of-range value, an unused number that is not zero, an altitude operation
  with no altitude, or an at-fix altitude without its fix is refused as a bad value and changes nothing.
- **OA-FLT-003** Every field records when it last changed (the source's time), when it became available and the message it came
  from; stating the value the record already holds changes nothing, not even the stamp.
- **OA-FLT-004** An operation is available no earlier than its stamped time plus the measured lag floor and no earlier than any
  operation before it (the clock never goes back); one stamped later than its receipt by more than the allowed clock
  difference is refused as a bad time.
- **OA-FLT-005** The plan lifecycle (proposed, active, departed, completed, cancelled, dropped) allows exactly the stated steps:
  proposed goes to active, cancelled or dropped; active departs, completes, is cancelled or dropped; departed completes or is
  dropped; dropped is reinstated by an active plan or completed or cancelled; completed and cancelled are final and a repeat of
  the same end is a restatement. A step back, a step that skips one, or an operation on a flight or plan that is not there
  (an operation other than setting a plan, which makes the flight) is refused and leaves the state; so is an amendment to a
  flight whose plans have all ended. A refused operation never makes a flight. The one way past an ended plan is the refile
  of OA-FLT-008.
- **OA-FLT-006** Every refused operation is counted by operation and reason and listed with its key, times, message and the
  state it found; a full list counts the entries it could not hold, so the counts stay exact whatever the list holds, and
  operations equal applied plus unchanged plus refused.
- **OA-FLT-007** A flight holds one plan view per reporting centre, because each centre reports its own status for the national
  plan; a second centre's proposal after the first one's activation is not a step back; a dropped view reinstated is counted;
  more centres than views are refused, never evicted.
- **OA-FLT-008** Two plans for one flight are listed as conflicts: a different plan identifier on a live plan, and the key filed
  again, which is a plan setting a plan identifier new to the flight on a view whose plan had ended (the view takes the plan) or
  for a centre the flight has no view for while all its plans have ended (a new view). This is the only way past an ended plan.
  A plan for a new centre on a flight whose plans have all ended with a plan identifier the flight already has, or none, is
  refused as terminal.
- **OA-FLT-009** An aircraft address held by two live flights, and a callsign, departure and arrival held by two live flights,
  are each listed as a conflict naming both; both flights stay in the table; the address lookup returns the latest claimant and
  a flight whose plans ended is no conflict.
- **OA-FLT-010** A handoff entered as steps is offered, optionally updated, accepted and completed when the owner becomes the
  accepting unit, or is retracted, fails or ends in the accepting unit taking control; an offer does not move the owner; a step
  with no handoff pending, a second offer while one is pending, and an update or a different acceptance after acceptance are
  refused. A handoff event of the feed is not an entry (OA-FLT-088).
- **OA-FLT-088** A handoff event of the SFDPS feed says what has already happened, so it sets the handoff by an operation of its
  own (`FlightOperation::HandoffFromFeed`, `OP_HO_FEED`), where a refusal under OA-FLT-010 would only leave the record wrong.
  - **Offer.** Offered to the unit named, from the unit named, else the owner, else unknown (shown as an unknown owner is);
    what was pending is replaced.
  - **Update.** The unit offered to changes. With nothing pending, or after an acceptance, it is an offer.
  - **Acceptance.** Accepted by the unit named, which is also the unit the record then holds as offered to, whoever it was
    offered to and with or without a handoff pending. When that unit is already the owner the handoff is over.
  - **Retraction and failure.** Nothing is pending. With nothing pending they are refused and counted.
  - **Take of control.** Nothing is pending and the unit named is the owner. No other step moves the owner.
  - **Time.** An event older than the handoff held is stale. At one time a later step (offer, update, acceptance, end)
    replaces an earlier one of the feed; any other change at that time is refused.
  - **An entry's handoff.** While a handoff an entry offered or accepted is pending, a feed event does what an entry of its
    step does and no more, and a failure does nothing. The flight's record marks which of the two made the handoff, and an
    entry that accepts an offer of the feed makes it an entry's.
  - **Count.** Each event applied where the entry rules would have refused it is counted by kind
    (`FEED_HANDOFF_BREAKS`, in the driver's report).
  - **Text row.** `HO_FEED <step> <unit> <sector> <unit> <sector>`: the offering unit, then the unit of the step, `-`
    for none. A row of one word a unit, as written before, is still read.
  - **Limit.** The record holds one handoff a flight, and an event it has no unit for (an offer, update, acceptance or take
    that names none, or names `???`) sets nothing and marks the handoff in doubt.
- **OA-FLT-089** A plan status of the SFDPS feed says what has already happened, so it sets the status of that centre's view
  by an operation of its own (`FlightOperation::StatusFromFeed`), where a refusal under OA-FLT-007 would only leave the
  record wrong. The rules for entries (OA-FLT-007, 008, 010, 011) are not changed by it.
  - **Ended, published active or proposed.** That status again, counted as opened again (`reinstated`). A new plan
    identifier is listed as the key filed again.
  - **Live, published ended or proposed.** Ended; an active or departed plan published proposed is proposed. A departed
    plan published active stays departed.
  - **Time.** A status older than the view's is stale. At one source time the message received later wins.
  - **What an opening again brings back.** A flight whose every plan was completed or cancelled keeps no controlling unit,
    altitude or handoff from before; it has what the feed says from then on. It keeps the aircraft address and the beacon
    code the feed assigned, which are the plan's, and it joins a track from them by OA-FLT-083 and OA-FLT-084 and from
    nothing else; a code of the bank it gave back stays given back, and it is given one as any live flight is.
  - **First published dropped.** A flight the table does not hold whose first status is DROPPED is held as a dropped
    plan. It counts for the table and takes units, handoff and assignments as published; it joins no track (OA-FLT-083)
    and is given no code of the bank. A dropped plan never keeps a live one out: in a full table a live plan takes the
    place of the dropped flight silent longest, whether it was first seen dropped or dropped later, and the removal is
    logged. A first DROPPED takes no flight's place.
  - **Limit.** A held dropped flight does not leave the address of a live plan open (OA-REG-002); with no flying plan
    at the address it counts as any claimant does. The regional session removes no dropped flight for its silence
    (OA-FLT-092 is of plans under way), so there a dropped flight stays until room is wanted.
  - **Limit.** A COMPLETED or CANCELLED status of a flight the table does not hold, and an ended status of a centre that
    holds no view of a flight it does, is refused. The record keeps no count of the statuses taken at one source time.
- **OA-FLT-011** A change older than the value a field holds is refused as stale and one at the same time with another value is
  refused (the earlier stays); an older restatement of the held value is no error; the rule holds for altitudes, the plan state
  and ownership.
- **OA-FLT-012** A flight leaves the table only by a removal that is written to the removal log first; a full table refuses a new
  flight and evicts none, except that a live plan takes a dropped one's place (OA-FLT-089) or, in the regional
  session, a quiet one's (OA-FLT-092); the sweep retires flights whose plans ended or that went silent, logged each, and removes none when
  the log has no room.
- **OA-FLT-013** After every step of every sequence of up to four operations over a fixed alphabet covering every operation kind,
  and of random sequences of sixty operations, the audit of the table holds: keys, indexes and chains, views, altitude forms,
  handoff units, stamps against the clock and the logs.
- **OA-FLT-014** Over random sequences, a flight has at most one plan view per centre, flights created equals flights held plus
  flights removed, and every removal is in the removal log.
- **OA-FLT-015** The same operations in the same order give the same table, logs included, and the same digest after every step.
- **OA-FLT-016** The table allocates nothing after it is made: the capacity of every collection is unchanged by twenty thousand
  operations with sweeps.
- **OA-FLT-017** The SFDPS adapter turns one decoded message into the operations it carries and no others: the plan from the
  status, a departure from an actual departure time on an active plan, the assigned, interim and requested altitudes with
  their forms (an interim stated as none is the state "none", not a number; VFR is never a number), the controlling unit,
  the aircraft address and the identity, one liveness operation for a message that states the plan proposed or active
  (the flight source still reports the flight; no plan field, applied at most once in 10 s of source time for a flight;
  it renews the lease when its source time is at most 90 s older than its receipt, because a TH position reaches the
  recorder about 70 s after the time it describes, its median distance from the ADS-B track being about 120 m at its own
  time and 13.5 km at receipt, and about 62 s of that follows the broker's own send stamp, 2 s precedes it; OA-REG-002), and one doubt operation for fields it could not read (OA-FLT-045); each
  carries the message's own time and the time it was received.
- **OA-FLT-018** A controlling unit the FAA gives as unknown makes no owner operation, a handoff `receivingUnit` with no event
  makes no handoff operation, and a handoff event missing a unit it needs makes none; each is counted, and the owner or handoff is marked in
  doubt (OA-FLT-045). The handoff events
  make their own operations: offer, update, acceptance, retraction, failure and taking control. The session's flight driver
  refuses an owner operation of an entry or a plain row (`SetOwner`, `SetOwnerParts`) that differs from the flight's owner
  unless a handoff of the flight names that unit (accepted by it, or offered to it): that change is the end of the handoff
  and the flight table completes it. The controlling unit of the recorded SFDPS feed (`SetOwnerFromFeed`, source mark
  "feed", row w5-03) stands for what controllers did and sets the owner with no take; a change of a held owner is counted
  (`feed_owner_changes`) and the operation is in the input log, so replay gives the same table. A whole-NAS run keeps only
  the session's own centre's copy of a flight, and counts the controlling units of other centres' copies it drops.
- **OA-FLT-019** A replay reads SFDPS recordings in receive order into the record, counts the lag of every message (received
  minus stamped), skips frames before the window and ends at the first frame after it, and announces each operation's
  availability time to the caller before applying it, so a question asked as of a time sees only what had aged in.
  The report retains reader errors and sealed-frame counts encountered before a bounded window ends. With no rows the lag
  prints `none`, as do the first and last receive times with no frames.
- **OA-FLT-022** The operations of one message share its time and its message number and are not a tie on a shared stamp: a plan
  made active and then departed in one message, and an owner and the handoff it ends, all apply; another message at the same
  time with another value is still a tie. An owner older than the handoff it would end leaves the handoff and its stamp as they
  are and is counted. A question is not advanced past an operation refused for its key or its time. Taking control, once a unit
  has accepted, is by that unit.
- **OA-FLT-023** The SFDPS replay tool refuses a recording directory the shared sealed-data guard names, before it lists or
  opens anything, and exits 2; every recording it reads is opened through the same guard.
- **OA-FLT-029** The adapter makes a callsign upper case and trimmed, and the replay keeps the latest position of each flight,
  bounded, as of the time it ages in.
- **OA-FLT-031** The replay remembers the time of the latest refile conflict of each flight, bounded.
- **OA-FLT-033** The core lists every flight that claims an aircraft address, newest first, by walking the chain of the address
  index, bounded by the table, and counts them all.
- **OA-FLT-040** The replay drops the position and the refile time of a flight when the table removes the flight; positions held,
  positions refused (table full), refile times held and refiles refused are printed, also at zero, and so are positions left out for
  a parent-message stamp too far ahead of receipt or a position stamp later than its availability time; the two timestamp
  rejection counts are separate. Positions without a time and stale positions are printed too (OA-FLT-047). A rejected position does not replace the last usable position.
- **OA-FLT-041** A flight's own position counts only when stamped at or before the question and no more than 120 s before it.
- **OA-FLT-043** H2 optional SFDPS replay observation retains source and receive time separately, identifies rows by stream/decoded-offset/row rather than recorder-sequence equality, and emits normalized operations, exact engine outcomes and resulting owner/handoff/altitude state. It is observed-state compatibility evidence, never independent controller prediction agreement.
  Operation kinds run 1 to 18; kind 18 is the doubt operation.
- **OA-FLT-044** H2 replay observations have explicit frame, row, event and output-byte budgets, a 64 GiB aggregate reservation of full opened input-file lengths (compressed on-disk bytes for `.oaf.gz`, plain bytes for `.oaf`), a 64 GiB decoded-byte budget and a 20,000,000 reader-step budget. The reservation is calculated from the actual guarded descriptors before any input bytes are read; per-input `reserved_bytes` is distinct from `bytes` actually read, which may be a prefix at the selected window end. A backwards window is rejected before output creation and by the shared audit replay entry point. A cap or sink failure stops with incomplete evidence and retained counters; a completed calculation means the selected compatibility window completed, not that every source file reached EOF, and does not imply qualified input or controller behavior. Audit state is single-use and starts empty.
  Messages not decoded make the footer `INCOMPLETE` (OA-FLT-046).
- **OA-FLT-045** A field the SFDPS decoder refused, or an owner or handoff unit given as unknown, is
  marked in doubt on the flight (status, assigned, interim, requested, owner, handoff); the held value
  stays but is never used as sure. A valid value clears the mark, and so does a doubt operation that says it no longer
  stands, from whoever set it. The session view carries the marks;
  a workstation entry authorized by the owner or the handoff is refused as `OWNER IN DOUBT` or
  `HANDOFF IN DOUBT`; a clearance in doubt reaches the predictor as unavailable and an owner in doubt
  as unknown. On the scope an owner in doubt is drawn as unknown ownership.
- **OA-FLT-046** SFDPS messages the decoder could not fit are counted as `not_decoded`; a run with any
  is `INCOMPLETE` in the report and in the audit footer.
- **OA-FLT-047** A position with no time is counted as `no_position_time`, and one more than 60 s older
  than its message as `position_stale`; neither replaces the held position.
- **OA-FLT-048** A facility's beacon code bank gives each live flight one discrete code and takes it
  back when the flight ends or leaves the table.
  - **Codes.** The bank is adaptation text, up to 64 ranges of four octal digits. A code ending in 00,
    0000, and every reserved or special code of FAA JO 7110.66H Table A-1 is never issued. Anything
    else in the text that is not a range is refused by its line.
  - **Issue.** No two flights hold one code, a flight keeps its code, and a returned code is the last
    to be reused. A bank with no free code refuses and counts the request, and the flight waits. An operation
    that leaves a flight not live (a completion, or a cancellation of a plan, including by full key) gives its
    code back in that operation; a SET_PLAN asking for an ended state is refused by the flight table and ends
    nothing. Retirement and sweeps give back the rest. Every code that comes back goes at once to the waiting
    flights, in the order they were refused, until none waits or none is free; a waiting flight that has
    ended is skipped, and nothing is counted as a refusal for it. A flight that ends and comes back live is
    given the first free code after the last one issued, not its old one while another is free. Nothing
    happens when no flight waits. The waiting list reserves one 64-byte flight key per flight the table can
    hold once a bank is loaded, and nothing without one.
  - **Limits.** The flight driver uses a bank only when one is loaded; the regional session and the
    operated console load one from a file (OA-FLT-065). The code is held in the bank; it is not sent to the
    aircraft or another system.
- **OA-FLT-049** Moving sectors between positions is one change of the whole assignment or none of it. It names the
  version the caller believes is current, the principal and the time, and gives every registered sector exactly one
  registered position. A position may hold no sector. Any fault refuses the change by its own name and count,
  changes nothing else and writes nothing to the caller's plan, and the fault named does not depend on the order of
  the input. This is a library (oa-sector-plan): the operated console runs it (OA-FLT-063).
- **OA-FLT-050** After a change, every owned flight has an owner that holds its control sector (the sector the owner
  took it for, not the one it is in) once the plan's transfers are applied, or the plan names the flight as needing
  action. An owner that held the sector and lost it is transferred to the new holder. An owner that holds no sector
  at all, or never held the control sector, is flagged and not moved. A flight with no owner is never listed, and no
  flight is listed twice.
- **OA-FLT-051** An open handoff is never completed, cancelled or changed by the plan. It is listed once, as retained
  only when the sender holds the control sector and the receiver holds the sector it is being handed into. Otherwise
  it needs action, and the plan says which side moved and who holds that sector now. A receiver that holds no sector
  is named before a receiving sector that moved.
- **OA-FLT-052** Each accepted change gives a new version and an audit record of the versions, principal, time, the
  sectors moved in order and the counts of transfers, flagged owners and handoffs. The assignment before the last
  change is kept, and undoing is an ordinary change back to it at the current version. It restores no owner: flights
  are planned from what is true then.
- **OA-FLT-053** The tables hold 128 sectors and 128 positions and one change looks at no more than 4,096 flights. At
  each limit the change is accepted and one past it is refused. These limits are our own, not FAA values.
- **OA-FLT-054** The holds table keeps at most 1,024 holds (our own limit), one per flight. A hold is the fix, the
  inbound course (1 to 360), the turn, the leg, an altitude if one was stated and an expect-further-clearance (EFC)
  time if one was given. A second enter for a flight is refused and never replaces the first. Every fault is refused
  by its own name and count and changes nothing else. The two time limits come from the caller, with no defaults. This
  is a library (oa-hold): the operated console runs it (OA-FLT-061), and it sends nothing and decides no clearance.
- **OA-FLT-055** Every accepted enter, amendment, EFC revision and EFC withdrawal takes the next number of one counter
  in the table, and no number is given twice. A change names the version the caller believes is current, so a late
  change or cancel meant for a cancelled hold is refused on a later hold of the same flight. Each accepted change
  returns an audit record of the hold before and after, both versions, the principal and the time. When no number is
  left the four writes are refused, and a cancel, which takes none, still works.
- **OA-FLT-056** An EFC must be after the time of the write and within the caller's limit ahead, and an amendment may
  not drop one: only an explicit withdrawal does. An amendment that leaves the EFC as it is is not checked against the
  time, so a hold whose EFC has passed can still be amended. The time a hold was entered never changes, and time
  never goes back for one hold.
- **OA-FLT-057** The due list names every hold once: EFC passed (longest ago first), due within the caller's limit
  (soonest first), no EFC (earliest entered first), then ahead (soonest first). It is never cut short: a list that
  does not fit, or a time before a hold's last change, is refused and nothing is written.
- **OA-FLT-058** The stack at one fix lists its holds by ascending altitude with unstated altitudes last, and marks
  every hold that shares a stated altitude with another. None is dropped, and a stack that does not fit is refused and
  nothing is written.
- **OA-FLT-059** An aircraft is judged against its whole cleared route and one lateral limit the caller gives. An
  update counts as off the route only when the distance less the position's own 95 percent radius is over the
  limit, and as back on it only when the distance itself is within the limit. Between the two nothing changes.
  - **Alert.** It is raised and ended after the caller's numbers of consecutive updates. There are no defaults
    and no FAA value in the library.
  - **Not judged.** A missing or doubtful route, an unknown position or radius, a position before the first or
    past the last point, a gap over the caller's limit and an update out of order each give a named reason. None
    of them ends a raised alert. A new route version ends it and says so.
  - **No alert is not on route.** The result without an alert says nothing about being on the route. The measured
    state is given beside it.
  - **Limits.** 128 route points; a longer route is refused by name and counted. The regional session runs it when the run gives every setting (OA-FLT-062).
- **OA-FLT-060** The distance to a route is the geodesic distance to its nearest point, over every leg. Legs are left
  out by a proven lower bound and the answer is bit for bit the one of the full search. Offsets to 1,000 km are
  within 5 cm of a dense-sampling reference and never below it.
  - **Past 1,000 km** the distance may read high and is an upper bound only.
  - **Work.** The geodesic solutions are counted and bounded. A position far from its route, or ringed by it, needs
    many more than one near it, so a caller with many aircraft must bound its own cycle.
- **OA-FLT-061** The operated console takes holds on the library of OA-FLT-054 to OA-FLT-058 (`oa-regional-session`
  console): `HOLD FIX=.. CRS=.. TURN=R|L LEG=..S|..NM [ALT=..] [EFC=HHMM]` for the selected flight, `HOLD AMEND ..`,
  `HOLD EFC HHMM`, `HOLD NOEFC`, `HOLD CANCEL`, `HOLDS` and `HOLDS FIX=..`. The session logic is in `holds.rs`.
  - **Limits from the caller.** The two time limits are the run options `--hold-efc-warn-s` and
    `--hold-max-efc-ahead-s`, both or neither, checked at startup. There is no default and no FAA value here. Without
    them no table is made and every `HOLD` command is refused with `hold limits not configured`.
  - **Audit.** Every hold command, accepted or refused, is appended to the entry audit chain with its principal and
    time before it takes effect, and the copy of the table is kept only when the append succeeds. With no chain the
    command is refused and says so. A principal the registry does not allow, or a time that is not positive, is
    refused without a record, because there is no role or no time to record.
  - **Log.** The command is one input of the session input log (record kind 23), so a replay with the same limits
    gives the same evidence. A replay without the limits differs at the first hold record.
  - **Flights.** The library names a flight by a number. The session keeps a fixed table of 1,024 from the full
    flight key to a number taken from one counter that is never given twice in the session. A flight that is not in
    the flight table cannot be entered. A hold whose flight later leaves the flight table is not dropped: it stays in
    the list, marked `FLIGHT GONE`, until the controller cancels it.
  - **Selection and time.** An entry or change acts on the selected flight only while the selection is still the one
    bound identity at its address in the current view; an unselected, stale or ambiguous flight is refused with its
    reason and never guessed. The command is dated by the session clock, never the wall clock. `HHMM` is a time of
    day on that clock, and the next such time strictly ahead of it is taken. The version a change names is the one
    the table has when it is typed.
  - **Console words.** The console row states the refusal reason as the session gave it, word for word.
  - **Memory and work.** About 160 KiB is reserved, in one box, only when the limits are given. A command copies
    all of it and does one scan of at most 1,024 numbers and one library call. A list or a stack copies the library
    table (80 KiB) and one list of at most 1,024 lines of 64 bytes, once per command and never per frame, and sorts
    at most 1,024 holds.
  - **Limits.** The batch `run` program takes no controller entries and so no hold options.
- **OA-FLT-062** The regional session judges each aircraft against its cleared route only when the run gives every
  setting: `--route-limit-m`, `--route-raise-after`, `--route-clear-after`, `--route-max-gap-s` and `--route-work-cap`.
  All five or none; a part is refused at startup naming what is missing, and with none nothing is reserved and no frame
  byte moves. No value has a default.
  - **Association.** A track belongs to a flight only through the corroborated flight view the level bust alert uses.
    Never by callsign text, never by position. A track with no flight, a flight with no route or a doubtful one, and a
    position or radius the library refuses are not judged, each with the library's reason, counted by reason. None of
    them raises an alert or ends one. The radius is the track's own estimate.
  - **Work.** At most the work cap of flights are judged in one cutoff, the one longest without a judgement first and
    then by address, so a flight put off is first in line next time: with the cap at 1 and 3 flights each is judged
    every third cutoff. The number put off is shown on the status strip (`ROUTE CHECK 40 PUT OFF`, OA-DSP-126). A track with no
    flight needs no search and does not use the cap.
  - **Gap.** A judged update follows the flight's last by up to one round-robin period, the most tracks the profile
    holds over the cap, in seconds. A gap setting below that period is refused at startup by name.
  - **Log.** The settings are logged as input record 24 before the first step, so a replay judges the same flights.
  - **Limits.** The library offers no precomputation for an unchanged route, so each judgement searches the route
    again. The session reserves a table entry and a candidate entry for each track the profile holds and one scratch of
    256 route points; a route over 128 points is refused by the library and counted.
- **OA-FLT-063** The operated console takes sector moves on the library of OA-FLT-049 to OA-FLT-053
  (`oa-regional-session`, `sectors.rs`) only when the run gives `--sector-config FILE`. Without it every sector command
  is refused `sectors not configured`, nothing is reserved and no byte of a frame, log or digest moves.
  - **Config.** Strict text of at most 65,536 bytes, read through the guard: `sector NAME`, `position NAME` and `assign
    SECTOR POSITION`, sectors and positions declared before they are assigned, at most 128 of each. A name is one to eight
    capital letters or digits. Blank lines and lines starting `#` are skipped; any other line, a repeated sector,
    position or assignment, a name not declared and a sector left without a position refuse the run, naming the line.
    No name, sector or position has a default.
  - **Commands.** `SECTORS` lists each sector with its position and the version, with the handoffs needing action.
    `SECTORS MOVE a,b TO p` moves any number of sectors in one change, all or nothing. `SECTORS UNDO` is the library's
    previous assignment, a change of its own. `SECTORS PLAN MOVE a,b TO p` shows the plan and changes nothing. A move
    or undo names the version the console saw and is refused when the sectors have changed since. A repeated sector,
    an unregistered sector and an unregistered position are refused by name. The most sectors one move names is 128.
  - **Ownership.** The flight table's owner is the controlling unit and sector as the source states it, and no sector
    move changes it. A flight's position is the holder of its owner sector, so a move changes only which position
    holds a sector. The plan's transfers are shown as what changed for the controllers (`NOW POS2 12`: these flights
    now belong to POS2), never written back as ownership. An open handoff is given with the sectors the source states.
  - **Flights.** Each flight held is counted once: given to the library, outside (its owner, or the sector its
    handoff goes to, is not a registered sector, as in another facility), without an owner, or doubtful (the source
    called its owner or handoff unknown, or the owner is not a name the display can draw). The four counts add up to
    the flights held. More than 4,096 flights is refused with both numbers and nothing is cut.
  - **Needs action.** A handoff the plan flags as needing action is named by ident, three and then `+n`, in the
    `SECTORS` listing and the plan, until the handoff ends, the flight leaves the table or the next accepted change
    judges it again. No time clears it.
  - **Audit.** Every move and undo is a controller entry on the session's entry chain with its principal and time,
    accepted or refused, and is recorded before it takes effect. With no audit chain it is refused, saying so. The
    list and the plan are queries and are not recorded. Which position this console is (the config's position of the
    actor's number, OA-FLT-094) is set at `ACTOR` and logged; the chain has the position selected (OA-AUDIT-019), not the
    scope. A number past the config's positions is refused with the range.
  - **Log.** Input record 26 carries the command (a move, an undo, the scope or the config digest), so a replay with
    the same config file gives the same evidence. The first sector record is the SHA-256 of the config file the run
    was given; a replay given another file is refused at that record naming both digests, and a replay given none is
    refused `sectors not configured`. Without `--sector-config` no byte is logged.
  - **Faults.** Nothing a controller types, a stale version, a full flight table, or a failed audit write ends the
    session or withholds a frame: each is a refusal shown on the console row with its reason, and a failed audit write
    changes nothing. A failed log write stops the log as it does for every input (holds too): the move, already audited,
    is applied, counted as not logged and the strip says so.
  - **Limits.** Reserved when the config is given: the plan (about 2.5 KiB) and 4,096 remembered handoffs of about 80
    bytes. A command copies both, allocates at most 4,096 flight facts and plan items once for that command, and
    does one pass over the flight table and the library's one sort of at most 4,096 flights.
- **OA-FLT-064** The regional session takes the converging-runway ghost config (OA-DSP-130) from `--crda-config FILE`
  on `run` and on `replay-log`, and runs no ghost without it. The geometry and limits are our own, not FAA values.
  - **Config.** Strict text of at most 4,096 bytes, read through the guard, of at most 8 pairs. A pair is the line `pair`,
    one line `mode tie` or `mode stagger METRES` (1 to 20,000), and two lines `approach NAME lat_e7=N lon_e7=N
    course_mdeg=N length_m=N half_width_m=N floor_ft=N ceiling_ft=N`, the keys in that order. Every number is a whole number with no sign
    but a minus: latitude within 80 degrees and longitude within 180 in 1e-7 degree, the course in thousandths of a
    degree TRUE (not magnetic) from 0 to 359,999, the length 1 to 20,000 m, the half-width 1 to 20,000 m. The floor and ceiling are feet from -2,000 to 60,000, the floor below
    the ceiling, and are compared with the altitude the frame holds for the aircraft, which is pressure altitude
    (1013.25 hPa) uncorrected: the frame holds no corrected altitude. Blank lines
    and lines starting `#` are skipped. Every other line, a repeated, missing, misplaced or out-of-range line, a
    repeated approach name, a ninth pair and a file with no pair are refused naming the line (a pair missing a part
    names its `pair` line). Nothing has a default: the file states every number.
  - **Fit.** Each region must lie within the 20 km local plane about the midpoint of its pair's two reference points;
    one that does not is refused at startup, naming the pair and the approach.
  - **Log.** Input record 27 is the SHA-256 of the file, the first record of a logged run with the option. A replay is
    given the same file again; another file is refused at that record naming both digests, and a replay given none is
    refused naming the digest the log was written under. Without the option no byte is logged and the run settings
    gain no line; with it they name the digest and each pair as stated.
- **OA-FLT-065** The regional session (`run`, `replay-log`) and the operated console load the facility's beacon code
  bank (OA-FLT-048) from `--code-bank FILE`, and give no code without it. The bank only assigns a code to a live flight:
  association, identity, tracks, alerts and every safety net are as they are without it. Nothing is sent to an aircraft
  or another system, and no text says so.
  - **File.** The bank text of OA-FLT-048, at most 2,048 bytes, read once through the guard. A missing file, one over
    the limit, one that is not text, a line that is not blank, a `#` comment or `RANGE lo hi`, a code that is not four
    octal digits, a reversed range, a 65th range and a bank with no code that can be issued stop the start. The reason
    names the line where there is one. A bank is never partly loaded.
  - **Log.** Input record 28 is the SHA-256 of the file, logged before any flight is seen. A replay is given the same
    file again; another file is refused at that record naming both digests, and a replay given none is refused naming
    the digest the log was written under. Codes are given in the order the flights go live, so the same log gives the
    same codes. Without the option no byte is logged, the run settings gain no line and no frame, log or digest moves.
    With it the frame, pixel, alert and entry digests are those of the run without it; the state digest differs
    only from the first refused code on, because it takes in the flight driver's counters.
  - **Readout.** On the operated console, selecting a flight shows `CODE nnnn` (octal) after the address, or `NO CODE:`
    with the reason, `EVERY ISSUABLE CODE IS HELD` or `NOT GIVEN YET`. While any live flight holds no code because the
    bank had none to give, the last part of the console row is `NO CODE n FLIGHT` (`FLIGHTS` unless n is 1), n being those flights (not requests),
    shown once, the text cut before it (an earlier notice in either form is taken out, and a text that only contains ` | NO CODE` is kept whole), and gone when every live flight has a code. On the regional session's
    track-loss row it is the last part and the first to give way, only when n is above zero. n is a running count of
    the flight driver, not a scan of the table. The request counter stays in the driver's counters and the evidence.
- **OA-FLT-066** The operated console signs a named controller in and out at each of its two local positions, from
  `--controllers FILE`, and keeps each controller's scope preferences in `--preferences FILE`. Without the registry no
  command is taken (`sign-in not configured`), `ACTOR` is as it was, and no byte of a frame, log or digest moves.
  Sign-in names who holds a position; it authenticates no one, and the entry audit records keep naming the unit.
  - **Required.** A live session at a display starts with `--controllers`, or with `--no-sign-in`, which says that it goes
    without; with neither, or both, it does not start. A script has nobody at it and a training session has simulated
    traffic, so both start without. The start record says which it was (OA-AUDIT-019).
  - **Entries.** With a registry an entry that states no position is refused, whatever the `ACTOR` is, unless it changes
    nothing but what is shown (a selection, the tools, the lists and the plan of a sector move) or is one that says who
    holds a position (`ACTOR`, the sign-ins, `NEXT`, `QUIT`). A conflict-alert control, whose line names its principal,
    is refused unless that is the `ACTOR`'s own position.
  - **Registry.** One `controller NAME` line each (one to eight capital letters or digits), blank lines and `#` lines
    skipped, at most 16 KiB and 256 names, read once through the guard. A line of another form, a repeated or bad name,
    a file that is not text and an empty registry stop the start, the reason naming the line.
  - **Commands.** `SIGNIN unit NAME`, `SIGNOUT unit` and `RELIEF unit NAME` for unit 1 or 2, or any position of a sector config
    (OA-FLT-094). A controller holds at most
    one position; a position has at most one controller. SIGNIN at a held position, SIGNOUT or RELIEF at an empty one,
    a controller held elsewhere, one not in the registry and a relief to the controller already there are refused with
    the reason. With a registry, `ACTOR unit` is refused until a controller holds that unit, and SIGNOUT clears it.
  - **Relief.** One command and one audit record name the outgoing and the incoming controller; the position is never
    empty between them. It moves no sector, hold, handoff or flight: what the position owns is as it was.
  - **Audit and log.** Every accepted or refused command is a controller-entry audit record (`SIGN-IN-V1`), appended
    before the holder changes; a command whose record cannot be appended changes nothing. Input record 30 carries the
    command with the preferences it restores; record 30 with the registry digest comes first, so a replay given another
    registry, or none, is refused. A replay reads no file.
  - **Preferences.** The settings the scope has: brightness, viewing profile (pitch, distance), range and centre. They
    are saved to the file on SIGNOUT or RELIEF and restored on SIGNIN or RELIEF. Brightness, range and centre are
    applied at once (OA-DSP-133); a viewing profile is not yet switchable, so the receipt names it `NOT APPLIED`. A controller with none gets the
    position's own settings. No safety setting is read, kept or changed. The file is strict text (`controller NAME`
    then `brightness`, `profile`, `range`, `centre` lines, each once, values the scope would take); an unreadable file
    is refused by line, sign-in goes on with the position's own settings and says so, and that file is never rewritten.
- **OA-FLT-067** A relief at a signed-in position is offered with a briefing and completes only when the incoming
  controller accepts. Off unless the console has the controller registry (OA-FLT-066): without it the new commands are
  refused as the others are and no byte of a frame, log or digest moves.
  - **Offer.** `RELIEF unit NAME` records an offer and shows the briefing; the controller at the position still holds it,
    and every other command works as before. One offer at a position at a time (`CANCEL RELIEF` first); a sign-out
    there drops it. `CANCEL RELIEF unit` withdraws it, refused when there is none.
  - **Accept.** `ACCEPT RELIEF unit NAME` is taken only from the controller offered, within 300 s of the offer on the
    session clock (our choice; no order gives one). With no offer, another name or a timed-out offer it is refused with
    the reason and nothing changes. On accept the position changes hands in one step as in OA-FLT-066.
  - **Briefing.** Built at the offer, one line each, citing FAA Order JO 7210.3EE paragraph 2-2-4c.1 (the position
    relief checklist items (a)(2) equipment and feed status with the raw-fallback state, (a)(9) special instructions,
    of which the session holds the sectors held (`(a)(9) SPECIAL INSTRUCTIONS: SECTORS HELD`), (a)(10) staffing, and the
    traffic items (d)(2) point-outs open between the position (or a sector it holds) and another (OA-FLT-068), (d)(3)
    holds, (d)(5) pending handoffs, (d)(11) handoffs to the position, open conflict and terrain alerts, flights in
    doubt and the NOT SHOWN counts), with 2-2-4f and 6-6-12. The checklist items the session has no state for (the
    status information area, airport conditions, weather, NOTAMs, communications and the other items named in the
    lines) are listed as NOT AVAILABLE, and so is flight data changes other than handoffs, which the session does not
    track. The alert lines say the alerts are unacknowledged, as the session has no acknowledge input.
  - **One moment.** The flights, point-outs, sectors, holds, staffing and raw-picture counts are read from the session
    at the offer; the feeds, alerts and warnings only the last drawn frame holds. The first line states the frame as
    `AS OF hhmmss`. The offer is refused, with the two times named, when the session is more than one frame period
    (1 s, the tracker's output period) past that frame, or when the raw picture differs between the frame and the
    session; the controller waits for the next frame.
  - **Bounds.** Every list is cut at 12 entries and the rest counted as `+N MORE`: the owned, handed off and incoming
    flights, the sectors held, the point-outs, the hold rows, the feeds and the NOT SHOWN lines. A line is at most 512 bytes (a longer one is cut and ends in `+CUT`) and a briefing at
    most 8 KiB (lines past it are replaced by `+N MORE LINES`) whatever the session holds, so repeated offers and cancels cannot fill the 16 MiB operator journal
    (200 are under 2 MiB).
  - **Reading it.** The console row is one row of 128 bytes. The offer's row names the offer and says
    `READ: BRIEF unit 1 TO N`; `BRIEF unit page` shows one page of the briefing of the offer open at that position, a
    page being one line or, for a line longer than a row, one numbered part of it (`BRIEF page/N Lline/lines
    [part/parts] text`), cut once at the offer, to leave room for the longest no-code notice, so they do not move while it is read, and every line can be read on the console and the parts of a line joined are the line exactly.
    BRIEF is a read: it is refused with no offer open and nothing is logged beyond the console row. Every line is also
    journaled in full.
  - **Audit and log.** Offer, accept, cancel and each refusal are controller-entry audit records appended before any
    change; the offer record carries the digest of the briefing and the timeout. An offer whose briefing could not be
    built (an empty position, a frame behind the session) is still offered to the log, with no digest, and refused
    there, so that refusal is an audit record and an input record like every other. Input record 30 carries each, so
    a replay rebuilds the same offers, accepts and refusals. The accept has request tag 6. Tag 3, an immediate relief
    in logs before this requirement, is retired: a log holding it is refused by name and never replayed as an accept.
  - **Stated hole.** "Accepts" means the console is told that the incoming controller accepts: a typed `ACCEPT RELIEF
    unit NAME` with the name offered. The session has no separate authentication of that controller (OA-FLT-066:
    sign-in authenticates no one), so anyone at the console can type the accept. The briefing is shown at the console,
    not to the incoming controller by any other path, and nothing records that the incoming controller read it.
- **OA-FLT-042** Clearing an assigned altitude is represented as the explicit nil form with zero bounds and its own source stamp; it is not converted to VFR or an unstated altitude.

## Point-out between positions (oa-flight)

Source: FAA Order JO 7110.65BB (effective 7/9/2026, Change 3), paragraph 5-4-7 POINT OUT, and the Pilot/Controller
Glossary entry RADAR POINT OUT, read on the FAA's site on 2026-12-06 (no text copied into the repository beyond the
short phrases below). The paragraph supports: the transferring controller must "obtain approval before permitting an
aircraft to enter the receiving controller's delegated airspace" (request and approve); in the en route case "automated
approval may be utilized in lieu of verbal approval" and, "if the receiving controller takes no action, revert to verbal
procedures" (an unanswered point-out ends and the voice procedure takes over); the glossary says radio communications
"will not be transferred" (the owner keeps the flight, and a point-out never changes an owner, a handoff or a stamp).
It does not give a time limit, a refusal, a cancel or any wording, and it adds duties this slice does not model (the
transferring controller obtains approval before later changes, the receiving controller issues restrictions and is
responsible for separation, interfacility automated point-outs may be restricted by letter of agreement). So the 60 s
limit, the refusal and cancel, the one-open-per-position rule, the 64-record book and every message are ours.
Searched for them (row w4-29): the NAS-IC-21009205 Rev G ICD leaves point-out procedures to bilateral agreements
(Part II B.1.8: "point out automation procedures must be defined in bilateral ATS agreements" and automated
negotiation "will not be supported"), and gives no answer time; the only 60 s in the ICD is the LAM and LRM response time
of 6.1, which is the logical response to a flight-planning message and a different quantity. JO 7210.3, ICAO Doc 4444 and
Doc 10037 were not available locally and were not consulted, so nothing in them is claimed either way. The 60 s and the
wording therefore stay ours, and a source found in one of those documents replaces them.

- **OA-FLT-068** `oa_flight::pointout` is a pure core with no input, output or clock: the caller supplies the
  time. A request opens one point-out of one flight, named in full (GUFI, address, centre and plan ID), from the
  requesting position to the receiving one; the receiving position approves or refuses it and the requesting
  position cancels it, each ending it. A flight has one open point-out per receiving position and may have
  others to other positions at the same time; a second request to the same position is refused whoever makes it.
  A position naming no unit, or the same unit on both sides, is refused. An answer from any position but the
  receiving one, a cancel from any but the requesting one, and an answer to a flight with none open, are refused
  as no point-out for the flight and position. Every request, approval, refusal, cancel and expiry returns a
  transition (the event, the state before and after, the flight, the two positions, the time requested and the
  time it happened) for the caller to audit, and a refusal returns a reason with fixed upper-case wording and
  changes nothing. A point-out never changes an owner, a handoff or a stamp of the flight table.
  - **Tests.** `crates/oa-flight/tests/pointout.rs`.
- **OA-FLT-069** A point-out waits `PO_TIMEOUT_MS`, 60 000 ms, for an answer. The value is our own: JO 7110.65BB 5-4-7 gives
  no time, only that an unanswered automated approval reverts to verbal procedures. It is expired when the time since the request is at least that:
  at 59 999 ms it can be approved, refused or cancelled, at 60 000 ms it cannot and is expired. A clock before the
  request expires nothing, and no time overflows. `po_next_expired` ends the first open one that is due, and the
  session ends every one that is due at the start of each cutoff, each as an expired entry on the audit chain
  (OA-UI-026) before it leaves the book. A record that cannot be appended leaves the point-out open: it is not
  expired without its record, it is tried again at the next cutoff, and until then it still counts as open (it
  marks the scope and the pair is not free).
  - **Tests.** `crates/oa-flight/tests/pointout.rs`, `tools/oa-regional-session/tests/point_out.rs`, and the
    cutoff test in `tools/oa-regional-session/src/runtime/transaction_tests/pointout_tag_tests.rs`.
- **OA-FLT-071** A point-out is about the flight as it was asked, and ends when that changes, not only at its time
  limit. After the flight events of each cutoff and before the scope's marks are set, the session ends every open
  point-out whose flight is no longer in the table (`FLIGHT DROPPED`), or is in it with no view for this centre (`NO
  VIEW AT THIS CENTRE`), or whose plan or address is not the one asked about (`PLAN REPLACED`), or whose owner is not
  the position that asked (`OWNER CHANGED`), or whose handoff state is not the one it was asked in (`HANDED OFF`), the
  first that holds in that order, each as an `ENDED: reason` entry on the audit chain before it leaves the book. The
  handoff state is kept with the request (`po_request_during`). A record that cannot be appended leaves that point-out
  open, the others are still tried and it is tried again at the next cutoff; the same holds for the time limit. While
  it stays open the scope draws no `PO` mark for it unless the flight still has its plan, address, owner and handoff
  state and one claimant decides the address (OA-REG-002; a second would put the mark on a block that may be the
  other flight), and the strip of a position that is party to one or more of them shows the line `PO END NOT RECORDED
  n`, n being how many, ahead of the other notices of the track-loss row. An approval or a refusal is taken only on a
  point-out found by the flight, plan, address and centre of the flight as it is now and the answering position, and
  only if the owner is known and is the position that asked and the handoff state is the one it was asked in
  (`answer_guard`); otherwise it is refused as `NO POINT-OUT FOR THIS FLIGHT AND POSITION`, and an owner in doubt as
  `OWNER IN DOUBT`, in which case the point-out stays open. A flight with no view for the centre has no entry to
  answer on. The scope marks a point-out only while one claimant decides its address, and it stays open until it
  ends. For a flying flight the claimants that decide are those of OA-REG-002; for one that is not flying (dropped)
  every claimant counts, so its mark is not put on the block of a flight that is flying.
  - **Tests.** `crates/oa-flight/tests/pointout.rs`, `tools/oa-regional-session/tests/point_out.rs` and
    `tools/oa-regional-session/src/runtime/transaction_tests/pointout_tag_tests.rs`.
- **OA-FLT-072** A flight has an aircraft type, set by its own flight operation (`OP_TYPE`, event line `FLIGHT ... TYPE
  <designator>`, `FlightOperation::SetAircraftType`) and by nothing else: it is not read from the callsign, the
  address or the plan. The value is an ICAO type designator held upper case and zero padded: 2 to 4 characters, A to Z
  and 0 to 9, the first a letter. The record holds none until one is stated, and a flight with none is a flight with no
  type (OA-DSP-147).
  - **Apply.** Like the address: a restated value is unchanged and moves no stamp, a later value replaces it, an older
    one is refused as stale and one at the same time with another value as same time, different value (OA-FLT-011). The
    value has its own stamp (`F_TYPE`). The operation needs a live flight; an unknown flight and an ended one are
    refused as for every other amendment. It changes no other field and clears no doubt.
  - **Refusal.** A value that is not a designator (all zero, one character, a lower case letter, a digit first, a
    blank or other character, a zero byte inside) is refused as a bad value, counted under the operation and the reason
    (OA-FLT-006) and listed; the type and stamp held are left as they were. The audit of the table (OA-FLT-013) fails on
    a held type that is neither blank nor a designator, and the digest holds the type.
  - **Everywhere.** The audit record of an operation (`StateProjection`) holds the type after it. The recorded event text
    and the input log carry it (`TYPE`; tag 18 of a flight operation in the log). No source adapter sends it yet: the
    SFDPS adapter makes no type operation, so only a recorded event, a log or a test gives a flight a type.
  - **Pin.** The flight record grew from 768 to 800 bytes: the type (4 bytes) and its stamp (24 bytes), with the padding
    the record's alignment takes. This is the only pin the change moves apart from the digests that hold the record.
  - **Tests.** `crates/oa-flight/tests/flight.rs`, the type tests of `tools/oa-regional-session/src/flight.rs` and
    `tools/oa-regional-input/src/input.rs`, and the log byte test of `tools/oa-regional-session/src/input_log_codec_tests.rs`.
- **OA-FLT-070** The book of open point-outs is a fixed 64 records of 80 bytes and never grows: a request to a full
  book is refused as capacity reached, drops nothing and leaves the book as it was; an ending frees one slot. The
  book is held beside the flight table and is not read by its digest, so a session that makes no point-out has
  every digest it had. `po_check` finds a book that is unsound: a slot in a state no open point-out has, a
  position missing or repeated, a time before the epoch, a free slot with leftovers, or two open for one flight
  and position.
  - **Tests.** `crates/oa-flight/tests/pointout.rs` and the unit test in `crates/oa-flight/src/pointout.rs`.
  - **Undo.** `UNDO` of a request cancels it, while it is still open and the entry was the actor's last in the 10 s
    window; `UNDO` of a cancel asks again, to the same position, and the request waits its 60 s afresh from the undo.
    An approval or a refusal is not undone (`UNDO REFUSED: CANNOT RESTORE`): the book cannot reopen a point-out, and
    the answer is the other position's. A request that has been answered, has ended or has expired since, or a cancel
    followed by another request for the pair, is `UNDO REFUSED: CHANGED SINCE`. The undo is the same cancel or request
    the controller could type, taken through the same checks and recorded on the same chain.
  - **Holes.** Revisit after 0.1.0 (`revisit: true`, hazard-log entry POINT-OUT-OURS). Only the request, approval and
    radio-stays-with-the-owner behaviours rest on JO 7110.65BB 5-4-7; the 60 s limit, the refusal and cancel and the
    wording are ours (see the search above), and the duties after approval are not modelled.
- **OA-FLT-073** A filed NAS route string (`agreed/route@nasRouteText` of an SFDPS flight message, row w2-51) is resolved to
  the identity-qualified route steps of OA-NAM-038 against the snapshot, by `oa_airspace::shell::nas_route`, on the resolver
  that OA-NAM-038 names (no second route model, no second step grammar). All or nothing: a route with one element that does not
  resolve is refused whole, counted by that element's reason, and the flight has no route; a partial route would make route
  conformance (OA-FLT-062) alarm falsely.
  - **Text.** The two ends are the departure and the destination airport and are the resolver's departure and destination;
    the elements between them are, in order, fixes and navaids, airway designators between two fixes, SID and STAR names,
    and latitude and longitude as `DDMMN/DDDMMW`. The string's separators (`.`, `..`, a lone `/` as in `./.`, a `*` after an
    airport) join, and so are not elements. The trailing `/hhmm` is a time, not part of the path: it is dropped from
    the path and returned as evidence. These separator rules are ours, read from the 977 distinct route texts of the SFDPS
    hour of 10 December 2026 (ZJX, 15:00 to 16:00 UTC); the FAA publishes the element, not a grammar we hold.
  - **Airways** are expanded from the entry fix to the exit fix over the airway legs of the snapshot in their NASR order, with
    the flight's level checked against the legs' minimum enroute altitude (a flight with no level is refused for an airway);
    **SIDs and STARs** are the CIFP procedures of the departure or destination airport with their transitions, chosen by the
    name or by the filed last or first point of the procedure (OA-NAM-038), and expanded as OA-RTE-014 and OA-RTE-015 say: the
    common route and the transition the neighbouring filed element names, the runway transition only when the runway is known,
    a revision of a procedure the cycle does not hold refused by name, and a leg that ends at no fix of the data making no point
    and leaving the next point not joined. A filed first or last fix that ends several procedures is that fix and chooses none.
  - **A row with an operation the normalizer has no form for** (row w5-03). A row is refused whole, once, and put in
    quarantine under the altitude-or-route reason only for an operation with no normalized form that the table cannot
    hold. A handoff event is none: a failure is carried as the feed's step (OA-FLT-088). An assigned altitude of the VFR on top plus, VFR or block form is carried in the form the
    flight table holds (`AssignAltitudeForm`); an assigned altitude at a fix, which the normalized row cannot name the fix
    of, and an interim altitude of any form but one altitude, are marked not carried (`AltitudeFormNotCarried`): the
    field is read as no altitude (the cleared form, never a value) and marked in doubt, and the rest of the row is
    applied. A handoff retraction is applied as a retraction (it names no unit). Before this, any such operation refused
    its row and the flight lost its plan, owner and handoff. Tests `a_row_with_an_altitude_form_is_applied_and_the_altitude_is_carried_or_marked_not_carried`,
    `a_handoff_retraction_is_applied_as_a_retraction_and_its_row_is_kept`, `a_row_with_a_handoff_failure_is_applied_and_keeps_its_route`,
    `an_altitude_form_is_held_as_it_is_or_marked_not_carried_and_never_given_a_value`.
  - **A name with several candidates and no route context** takes the candidate nearest the previous resolved point (the
    departure airport for the first) by geodesic distance (WGS84, `oa-geo`), and the choice, its token, candidate count and
    distance are returned as evidence; two candidates whose distances differ by under 1 NM (1,852 m) refuse the route as
    ambiguous, unless the two lie within 1 NM of each other (one place, such as a VOR and the DME at its site: either gives
    the same route). This is ours: an ICAO Item 15 route keeps refusing such a name (`AmbiguityPolicy::Refuse`).
  - **A fix-radial-distance** (`PIE353066`: the fix, a three-digit magnetic bearing, a three-digit distance in nautical
    miles) is the point at the true bearing and distance from the navaid (WGS84, `oa-geo`, the same geodesy as the rest of
    the route). The true bearing is the magnetic bearing plus the navaid's magnetic variation, east positive. The variation
    is the navaid's own, taken from the NASR `NAV_BASE` record of that navaid: `MAG_VARN` (degrees), `MAG_VARN_HEMIS` (`E` or
    `W`) and `MAG_VARN_YEAR` (the epoch, kept with the value). It is never taken from a model of the field and never from
    another row; a navaid whose record gives none has none, and the radial is refused for the missing variation. The
    variations of a route-reference snapshot are written beside it (`<snapshot>.variations`, named for the snapshot's SHA-256,
    one line per navaid with its source line), since the snapshot has no column for them; a file for another snapshot is an
    error. The navaid of a record is the snapshot's navaid of the same identifier and a navaid kind within 1 NM of the
    record's position (ours: the pairing rule).
  - **A coordinate point** is one kind of `RouteStep` and of `ConvertedRoute` point (`RouteSource::Coordinate`, class
    `COORDINATE_POINT_CLASS`), shared by a latitude and longitude and by a radial-distance fix; it carries its token as its
    identifier and its position in 1e-7 degrees. `resolve_icao_item15` makes the same point for a latitude and longitude with
    no snapshot point at it, where it refused it before: a position that names no row is a position, not a lookup failure.
  - **The national route reference** is the snapshot built with `oa-adapt build --route-reference`: every NASR
    fix, navaid and airport with its position, every airway as its ordered fix list with its minimum enroute altitudes, and the
    every SID and STAR of the cycle's CIFP, whatever the airport (the approaches are those of the area's airports). It is
    for resolving route text only, and is the NASR cycle effective 29 October 2026 (CIFP 2611 of the same date); it is
    11.2 MB. The resolved route keeps every point of the text;
    route conformance and the conflict probe use the part of it they need. Ours: the scope name, and the rules of the
    next three bullets for an airway read against its coded order, a dogleg flag and an airway after an airway.
  - **An airway flown against its coded order (ours, from the NASR data; row w2-51).** The airway legs of the reference are in
    NASR order (`POINT_SEQ`); a text may fly them the other way. NASR names no one-way airway: the layout (`AWY DATA
    LAYOUT.pdf` of the 29 October 2026 cycle) gives `MIN_ENROUTE_ALT_DIR` and `GPS_MIN_ENROUTE_ALT_DIR` as the direction of
    that MEA, and `MIN_ENROUTE_ALT_OPPOSITE` and `GPS_MIN_ENROUTE_ALT_OPPOSITE` as the MEA the other way. Of the 19,540 rows of
    `AWY_SEG_ALT.csv`, 11,032 carry a MEA with no direction (V airways, which are two-way by definition, among them) and 7,940 a
    GPS MEA with no direction, and only 856 carry an opposite MEA and 1 an opposite GPS MEA, each with its directions. A MEA with
    no direction therefore holds both ways; it is the direction fields that say where it does not. The rule: against the coded
    order a leg takes its opposite MEA when it has one, else its MEA when that has no direction, and is refused when the MEA
    has a direction and no opposite (not known the other way); a GPS MEA with no direction holds both ways and one with a
    direction is refused (the reference holds no opposite GPS MEA). The level is checked against what holds in the way flown.
    Evidence beside the data: of the 919 texts the resolver refused in the hour of 12 December 2026 (ZJX, 15:30 to 16:30 UTC),
    255 were refused for this, and none of the 971 legs of the airway each flew against its order has a direction or an
    opposite value on its MEA or GPS MEA; the text is the agreed route of the host, which accepted those flights. What would overturn it: a NASR or FAA source naming an airway or
    a leg as flown one way only. The earlier rule (an airway is read only in its coded order) refused 180 of the 977 distinct
    texts of 10 December and 255 of 919 refusals of 12 December.
  - **A dogleg flag is a turn point (ours, from the NASR layout; row w2-51).** `DOGLEG` is "a turn point not at a NAVAID", and
    the layout says a GPS RNAV route (Q, T, TK) has it at its first point, its end and every turn, so a leg with the flag is
    a leg of the airway as any other (4,386 of the 19,540 rows have it). Only `AWY_SEG_GAP_FLAG` (airway discontinued) and
    `SIGNAL_GAP_FLAG` refuse for a discontinuity. Treating the dogleg flag as a gap refused every text that flew a leg of a
    Q or T route between two turns: 121 of the 919 refusals of 12 December.
  - **An airway named straight after an airway (row w2-51).** In `A.J12.C.J13.E` the fix C ends J12 and starts J13 and is named
    once. J13 starts from the last point of J12; an airway named after anything but an airway has no entry and is refused as an
    unknown airway, and one that does not hold C is refused as holding no such point. The text separators do not tell
    `C..J13.E` from `C.J13.E`, so both are read the same.
  - **A fix and a radial and distance of five letters (row w2-51).** `REFER090010` is eleven bytes, the length of a latitude
    and longitude without its slash, and was read as one and refused as an unknown point; a text is a latitude and longitude only
    where it has the shape (digits, `N` or `S`, digits, `E` or `W`). A radial and distance ends in six digits and is never
    dropped as a SID or STAR name that the snapshot lacks (the drop below is for names that end in a digit and are no such
    point). A radial from a fix that is no navaid has no variation of its own and is refused for that.
  - **An airport with no ICAO region code (row w2-51).** NASR leaves the field blank for an airport outside the area it covers
    (Bahamas, Canada, Mexico, the Caribbean). Such an airport as the departure or destination was refused as a malformed model; it
    has no procedure in the reference, so it is looked up for one, finds none, and the route between the ends resolves.
  - **A SID or STAR the snapshot holds no procedure for** (an airport outside the area's CIFP) is dropped from the end of the
    text it names, only when the rest of the text resolves without it, and the drop is returned with the route. The route is
    then the part of the filed route between the procedures. Both ends may be dropped together when neither alone leaves a
    route that resolves (each end's name is then a procedure of an airport outside the area). A refusal names the first
    element that fails once such an end name is set aside, so a missing procedure is not named for another element's
    failure. Ours: the rule.
  - **The runtime attach.** A filed route event (`EventKind::FiledRoute`, source Route) whose text has no colon is NAS route
    text. It names no aircraft address of its own: the route is keyed by the flight's own full key from the flight table,
    found by the GUFI, and a text for a GUFI the table does not hold is quarantined and counted (`route_for_unknown_flight`).
    The level of its airways is the plan's requested altitude (`requested_altitude_ft` of the event, the simple form of
    `requestedAltitude`), else the flight's assigned altitude when it is one simple value, else none (then airways are
    refused); which was used is counted (`level_requested`, `level_assigned`, `level_neither`). A text the resolver refuses
    is counted by the refusal's name and leaves the flight with no route from it (a fence of the refusal keeps an older route
    from standing as current). The event's text cap is 1,024 bytes (`MAX_FILED_ROUTE_BYTES`; the measured longest of the hour
    is 305), and the adapter carries a text only up to 512 bytes (`MAX_FILED_ROUTE_ROW_TEXT_BYTES`) so its OA-RS row stays
    inside the 768-byte line; a text it does not carry is counted (`sfdps_route_text_unusable`).
  - **Limits.** A text over `MAX_NAS_ROUTE_TEXT_BYTES` (1,024: three times the 305-byte longest text of that hour; ours) or
    with a byte outside printable ASCII is refused. Names the reason of each refusal (`NasRouteReason::name`).
  - **Sources.** NASR 29 October 2026 subscription files `FIX_BASE`, `NAV_BASE`, `APT_BASE`, `AWY_BASE`, `AWY_SEG_ALT` (FAA
    National Airspace System Resources, CSV distribution; `MAG_VARN`, `MAG_VARN_HEMIS`, `MAG_VARN_YEAR` of `NAV_BASE`); the
    NAS route text from the SFDPS `agreed/route@nasRouteText` (FIXM 3.0 NAS extension); the radial-distance form and the
    airway and procedure forms from the FAA flight-plan route grammar as OA-NAM-038 cites it. Everything marked ours above is
    ours, with its reason beside it.
- **OA-FLT-083** A flight plan joins a track by its assigned beacon (Mode 3/A) code as well as by the aircraft address
  (row w2-74). The plan's code is a field of the flight record set by its own operation (`OP_BEACON`, event line
  `FLIGHT ... BEACON <four octal digits>`, `FlightOperation::SetBeacon`, tag 20 of a flight operation in the input log),
  taken by the SFDPS adapter from `enRoute/beaconCodeAssignment/currentBeaconCode` (the decoder's column is the four octal
  digits read as a decimal number; the adapter makes the number the digits stand for, so octal 4123 is 0o4123, and a
  column with a digit above 7 or all zero makes no operation). The join is recomputed at every cutoff from what the flight
  table and the tracker hold then: it holds no state of its own, so the same input log gives the same joins, and a join
  never outlives its reasons. **Source.** JO 7110.65BB 5-2-1 b has the computer assign the beacon code of a flight, and its
  note says that a code assigned by the ARTCC computer gives the adjacent facility advance information on the aircraft and
  causes auto-acquisition of it before the handoff: the assigned code is what ties a plan to a radar track. The rules of how
  ERAM and STARS do that are not in this repository's documents, so every rule below is ours unless it names an order.
  - **Live plan.** A plan of the facility is the plan view of the runtime's centre while it is proposed, active or departed.
    A dropped, completed or cancelled plan holds no code and no address for the join. A code is held per plan, not per
    centre; a plan with no view of the runtime's centre is not the facility's. Ours.
  - **Discrete.** A code joins only if it is discrete: a discrete code is any Mode 3/A code except those ending in zero zero
    (JO 7110.65BB Pilot/Controller Glossary, DISCRETE CODE; JO 7110.66H Appendix C 2.e counts the 64 others), so 1200, 7000,
    7500, 7600 and 7700 are never one; and it is not a reserved or special code of JO 7110.66H Table A-1 (`code_is_discrete`,
    OA-FLT-048), which many aircraft hold at once. Every other code is refused: counted for the plans that hold it and the
    tracks that report it, and never joined. Excluding the Table A-1 codes that do not end in 00 is ours. JO 7110.65BB 5-2-1 b
    says the computer assigns only discrete codes unless every discrete code allocated to the facility is in use, so a plan
    holding a non-discrete code is the exhausted case, and the code cannot name one aircraft.
  - **One and one.** A discrete code joins when exactly one live plan holds it and exactly one track holds it, and that
    track reports it now. A code two live plans hold, or two tracks hold, with a current report of it on the track side
    and the plan side present, joins nothing and counts as one ambiguous code. A track that last gave the code longer ago
    than the bound still holds it: it never joins, but it makes the code ambiguous for a second track that gives it now.
    Ours: no order gives a rule for which of two takes it, and a guess would put a plan on a stranger's aircraft. The
    first measurement (12 December 2026, 15:30 to 16:30 UTC, ZJX) counted only current reports on the track side and
    found plans whose code alone picked another track than their address in 78 of 542 plans with both, most often with
    the address track's own report of the code a little too old; the stale holder is counted since.
  - **Current.** A track reports a code only if it was given within `ADOPT_CODE_AGE_NS` (36 s, three scans of 12 s, the age
    the radar fusion already takes a code to be current) of the cutoff, and only if the sources agree: a code older than
    that, in the future, or held as at odds between two sources at one time is no report. Ours, the bound as the fusion's.
  - **Address wins.** A track whose address names a plan (OA-FLT-090) is joined to it by the address, and a code
    join to another plan for that track is refused and counted as a conflict. A plan whose own address names a live track
    is joined only to that track: a code that picks another track for it is a disagreement, refused and counted as a
    conflict, and the plan's address track stands. A plan whose address names no live track may join by code, and counts
    as one the address cannot check. A track whose address names no plan has no address join and may join by code.
    The conflict alert and the other products ask one question, whether the track has a joined plan: an address stated by
    one or several live plans, or a code join. Ours.
  - **Ending.** A code join ends at the first cutoff at which any reason of it is gone: the track reports another code or
    none, its code is stale, the plan is dropped, completed or cancelled, the plan's code changes (5-2-1 b: computer-assigned
    codes may be modified), the code becomes ambiguous, or the track ends. Each end is counted by its cause (`plan dropped`, `code changed`, `stale`, `track
    gone`, `other`). A join is between one plan and one track at one cutoff and never carries over: the code on another
    track joins that track, and the first is ended.
  - **Measure.** For each plan with an address and a code, the code alone must pick the track the address picks. The run's
    tally counts the plans where it does, where it picks another track (a wrong join, listed with the first 20 reasons) and
    where the address has no track to compare, and the whole-NAS report prints them with the joins by address, by code and
    by both, the ambiguous and the refused codes and the conflicts. It also prints, in distinct plans, what the code alone
    and the code with the position check of OA-FLT-084 put on a track, sorted by the address the feed gave the plan
    (right; wrong, a track having the plan's address and the code naming another; no track at the address; no address,
    which cannot be judged), and the product's joins by the address and by a confirmed code; `all_centres.py` sums the
    lines over the centers (row w5-03).
    The record says which plan stood on which track and by which join (`joins.tsv`), and `shadow-compare` judges each
    by two things the join does not read, the flight name the aircraft broadcasts and ERAM's published position of the
    flight against the track (`judged.txt`). A name counts
    by when it was broadcast: a span is judged by the names of its own time, or with none in it of a minute either side,
    so the next leg's name later in the window says nothing of this one. Two kinds of the record say what reached a
    controller or a display, `drawn` (the plan the cutoff's block holds, corroborated) and `published` (what the
    interface gave as joined); no flight data on a wrong aircraft is counted on those two. The interface also gives, with
    its key, a code join the position check has not confirmed: `unconfirmed`, judged in a line of its own. The others
    (`address`, `pick`, `joined`, `refused`) say what the join found and are diagnosis. `own-` and `rest-` with `full`,
    `limited` or `none` say what block each flight under way had as the frame made it, the first for the flights the
    session's center owns or is offered.
  - **Measured (12 December 2026, 15:30 to 16:30 UTC, ZJX, SFDPS plans kept local; row w2-75 first made with two runs that agreed, then remade after the route store was keyed by the plan and the ends of a route were judged by the airports: two further runs, the second with the plans listed).**
    Of the 599 plans joined by code, 390 were confirmed at some cutoff and 209 never (341 and 258 before the two changes:
    the key gave 361 and 238, the ends 390 and 209). Track-cutoffs of code joins by outcome: on the route 171,979, near an
    airport 35,842, plan not fresh 46,890, no route or airport 10,313, outside the corridor 76,720, far from the airports
    183,450, level not the plan's 70,039. Confirmed joins that left (unconfirmed at the next cutoff, join standing): 754
    times, 289 plans (575 and 236 before). Of the 465 plans whose code and address agree, 311 were confirmed at some cutoff
    and 154 never; 175,804 of their 478,362 track-cutoffs were confirmed (before: 288, 177 and 160,803). The 154 met most
    often: far from the airports 117, outside the corridor 14, level not the plan's 10, no route or airport 9, plan not
    fresh 4. The key moved none of the agreeing plans, which all state an address and had their route already: it gave 20
    plans joined by code only theirs; the ends gave 29, 23 of them agreeing. Of the 19 plans whose code picked another
    track than their address, the check would have confirmed 1 (20 of the 6,788 track-cutoffs; unchanged). Update p99 191.22
    ms (max 424.01 ms; the gate is 500 ms; 178.59 and 176.47 before, 176.27 the run before this row) with the laptop at
    load 2 to 3: more routes resolve and are measured; peak resident memory 292,372 KiB (289,804 and 290,680 before, 290,240
    the run before this row).
  - **Why the agreeing plans flew over 40 NM from their resolved route (row w2-75; 105 plans, 20 taken spread over them in
    order of GUFI, the route texts filed for each listed beside the nearest point of the route).** In 49 of the 105 the
    nearest point at the farthest was the first point of the route with the track behind the first leg, in 55 the last with
    the track beyond the last leg, in 1 a leg: 104 are the ends of the route. Of the 20, 5 were behind the first point and 15
    beyond the last. In 18 the text names a SID or a STAR (`CSHEL8`, `ICONS8`, `GAIRY2`, `SHFTY6`, `GNDLF3`, `CUUDA3`,
    `DMSTR2`, `BANGZ2`, `STOCR7`, `CLMNT3`, `LUBBR4`, `TTHOR3`, `ROBUC3`, `BAYPO2`) that the snapshot cannot expand, so the
    route is the part between them and the track was on the procedure (that the distances run to 200 NM is read from the
    positions, the procedures' own paths not being in the snapshot). In 2 (`NOKIE..KBQK`, `SHRKS..KMCN`) the text names no
    procedure and the last leg runs from the last point straight to the airport, which the plan states and the polyline
    lacks. In 7 (`ICONS8` to `CAE122017`, `2808N/08234W` to `PIE353053`, `RRS` to `PAM348029`, `GSO232045` to `FLO299050`,
    `CSHEL8` to `ROGAN086004`, `ROD185025` to `SAV275048`, `CSHEL8` to `CRG010038`) the route was amended after filing: a
    direct clearance written into the plan. Each was read as the newest route as of the cutoff, and none changed the
    destination. None was a route resolved wrong, and no route was guessed; what was our misreading was that the track
    behind or beyond an end of a route was never given the airport it was leaving or approaching, and it is now (above).
    A track on a SID or STAR farther than 30 NM from its airport is still unconfirmed: deciding it needs the procedure (the
    snapshot has none for these airports) or the fact that the text names none, which the route revision does not keep (a
    flag on the revision would move the route digest and the pins that hold it); that is left.
  - **Cost.** One walk of the flight table and the track list a cutoff into lists reserved at the table's and the
    tracker's capacity, sorted in place; nothing is allocated in a frame (OA-REG-081).
  - **Not in this row.** A code join does not by itself make the plan the track's drawn plan: that is the position check
    of OA-FLT-084, which confirms a code join where the track is where the plan expects it. An unconfirmed join keeps the
    effect of this row only: it answers whether a plan holds the aircraft, for the measurement and for the conflict alert's
    pairs of aircraft with no plan (OA-CA-078). A track has a plan when the flight table claims its address or a live plan
    is joined to it by code, and a track whose code turns to 1200 loses the code join at that frame and is untracked again.
  - **Tests.** `tools/oa-regional-session/src/plan_join_tests.rs`, `crates/oa-flight/tests/flight.rs` (the operation),
    `crates/oa-flight-sfdps/src/adapter.rs` (the digits), `tools/oa-regional-input/src/input.rs` and
    `tools/oa-regional-session/src/input_log_codec_tests.rs` (the event line and the log tag).
- **OA-FLT-084** A flight plan joined to a track by its assigned beacon code (OA-FLT-083) is CONFIRMED only where the
  track is where the plan expects it (row w2-75). A confirmed join makes the plan the track's drawn plan and lets the
  route and level conformance and the conflict probe judge it, as an address join does; an unconfirmed join keeps the
  effect of OA-FLT-083 only (conflict alert eligibility, `plan_joined`). The callsign the track says can also keep a
  join from being confirmed (OA-FLT-093). The check is made again at each cutoff from what the
  flight table, the route store, the adaptation and the track hold then, and holds no state that decides it but how long
  a track has said no callsign (OA-FLT-093), so the same
  input log gives the same confirmations; a confirmed join that no longer fits is unconfirmed at that cutoff and
  counted. An address join is not touched: a track the flight table names by address is drawn and judged as it was, and the
  check is made on its code join (if any) for the count only.
  - **Where the plan expects the track** (`plan_confirm::judge`, in this order). The plan is active or departed; the track
    has a position; then, with the plan's resolved route (the route the conformance judges, `lookup_route`, with at least
    two points), the track is within `CORRIDOR_M` of the whole route polyline (the nearest point of any leg, as
    OA-FLT-060); without one (no route, a doubtful one, or one the library will not measure), the track is within
    `AIRPORT_M` of the plan's departure airport if the plan is active (not known to have departed) or of its departure or
    its arrival airport if it has departed; and the level fits. A plan that names no airport the adaptation holds, and has no
    resolved route, has nothing to confirm by (`no route or airport`). The airports are those of the adaptation (ICAO or FAA
    identifier, `AirportIndex`); an identifier two airports of different position share names none. A resolved route that
    the track is outside of is not rescued by an airport, except at its two ends: the resolved route is the part of the filed
    route between the SID and STAR the snapshot lacks (`resolve_nas_route` drops a procedure name it cannot expand, and the
    legs from the departure airport to the first point and from the last point to the arrival airport are no part of the
    polyline either), so a track whose nearest point of the route is the first point and which lies behind the first leg, or
    the last and beyond the last leg, and is outside the corridor, is judged by the airports the phase allows, as a plan with
    no route is (`near an airport`, the route's distance still counted). A track beside a leg, in the middle of the route,
    is not.
  - **Level.** The plan states a level when its assigned or interim altitude is one level (the levels the route conformance
    judges against, not in doubt). The track fits when it is within the tolerance of ICAO Doc 4444 8.5.5.2.1 of a stated
    level (200 ft from FL290 to FL410, 300 ft elsewhere, as OA-DSP-118 has it), or is climbing from below or descending from
    above one at `MOVING_FPM` (300 ft a minute) or more. A plan that states no level, and a track with no altitude, are not
    contradicted. The 300 ft a minute is ours: the tolerance in one minute.
  - **The numbers, and their sources.** `CORRIDOR_M` = 18,520 m (10 NM) and `AIRPORT_M` = 55,560 m (30 NM) are ours. No
    document of this repository gives a distance for an aircraft being on its filed route or near its airport (the route
    conformance's lateral limit is a number each run gives, as OA-FLT-059 says; JO 7110.65BB's radar separation minima are
    between two aircraft), and no outside document was consulted, so none is cited. The corridor is wide on purpose:
    aircraft are cleared direct and vectored off the filed line, and the check tells the plan's aircraft from a stranger, it
    does not judge conformance (a confirmed join then has the run's own limit). The airport reach is a terminal area, so a
    track climbing out or descending in is inside it. Both were chosen before the first measurement and are the values the
    measurement below was made with; neither was changed after seeing it. The level tolerance is the repository's own from
    Doc 4444, and `MOVING_FPM` is ours.
  - **What a confirmed join changes** (`runtime/code_join.rs`, `check_code_join`). Where the address names no plan for the track (no
    flight claims it, or several do), a confirmed code join gives the plan's view as the track's corroborated flight view,
    which the data block, the level bust and route conformance, the conflict probe and the controller views read, with the
    same freshness an address join needs (the plan's flight data received within the tracker's drop time, and no stamp after
    the cutoff). It does not need the plan's address to equal the track's, or a callsign of the track: the position is the
    evidence, and a callsign that is another flight's keeps the join unconfirmed (OA-FLT-093). The association tally's gates still count addresses only. Where one plan states the track's address, the
    address path is used whatever the check finds.
  - **A route needs no address** (the store keys a route by the plan, row w2-75). The route store keyed a route by the
    flight's full key, which needed an address in 1 to 0x00ffffff (row w2-51 in regional-session.md), so a plan that stated
    no address had no route stored and was checked against its airports only (304 texts of the hour were quarantined for
    it). A plan with no address is now keyed with address 0, as a plan of its own: `valid_refusal_key` takes 0 to 0x00ffffff,
    `nas_route_stage::stage` refuses only an anonymous address (above 24 bits), and an issue to the trajectory library, which
    needs the aircraft's address, is made under the track's (`prepare_route_issue_with_leg` reads the store by the plan's key
    and signs the issue, and its route provenance, with the track's address). The stored key of a plan that states an
    address is the same as before, so no digest of a flight that states one moves. With it 1,675 texts were put to the
    resolver (1,371 before), 1,001 resolved and 674 were refused, none quarantined for want of an address.
  - **Counts.** Each cutoff counts the code joins confirmed and not, each by its outcome (`on the route`, `near an airport`,
    `plan not flying`, `plan not fresh`, `no position`, `no route or airport`, `outside the corridor`, `far from the airports`,
    `level not the plan's`), the joins not looked at, and the joins confirmed at the cutoff before and not now with the join
    standing (`left`). The run's tally keeps the distinct plans, the track-cutoffs by outcome, the left count, and for the
    plans with an address and a code the agreeing picks and the picks the address refused, each with its distance from the
    resolved route in buckets (2, 5, 10, 20, 40, 80 NM, farther, no route); the refused picks are checked for the count and
    are never joined. The whole-NAS report prints them (`position check of the code joins`).
  - **Measured (12 December 2026, 15:30 to 16:30 UTC, ZJX, SFDPS plans kept local; two runs, every count the same in both).**
    Of the 599 plans joined by code, 341 were confirmed at some cutoff and 258 never. Track-cutoffs of code joins by outcome:
    on the route 156,814, near an airport 21,754, plan not fresh 46,890, no route or airport 12,251, outside the corridor
    98,633, far from the airports 210,408, level not the plan's 48,483. Confirmed joins that left (unconfirmed at the next
    cutoff, join standing): 575 times, 236 plans. Of the 465 plans whose code and address agree, 288 were confirmed at some
    cutoff and 177 never; 160,803 of their 478,362 track-cutoffs were confirmed. The 177 met most often: far from the
    airports 119, outside the corridor 34, level not the plan's 10, no route or airport 9, plan not fresh 5: so 128 of them
    had no resolved route and were never within 30 NM of an airport the rule counts, which is the rule's limit and not a
    failure of the position (221,714 of the 478,362 track-cutoffs of these plans had no resolved route to measure from), and
    34 flew outside 10 NM of their resolved route (distance from the route, track-cutoffs: to 2 NM 125,877, to 5 NM 20,008, to
    10 NM 16,189, to 20 NM 18,089, to 40 NM 22,698, to 80 NM 22,390, farther 31,397). The expectation that almost all the
    agreeing picks are confirmed is therefore not met (62 per cent); the cause is that most of the hour's flights have no
    resolved route and are in cruise, away from their airports. Of the 19 plans whose code picked another track than their
    address, the check would have confirmed 1 (20 of the 6,788 track-cutoffs; distance from the plan's route, track-cutoffs:
    to 2 NM 0, to 5 NM 4, to 10 NM 16, to 20 NM 56, to 40 NM 188, to 80 NM 157, farther 2,283, no route 4,084): the
    expectation that almost none is confirmed is met. Update p99 178.59 ms and 176.47 ms (max 287.19 and 288.79 ms; the gate is
    500 ms, the run before this row 176.27 ms) with the laptop at load 2 to 3; peak resident memory 289,804 and 290,680 KiB
    (290,240 KiB before).
  - **Cost.** One search of the route store's revisions and one nearest-point search of a route for each code-joined track
    of a cutoff (at most the route conformance's solutions per track); the table is reserved at the track capacity, the route
    scratch at 256 points and the airport index (one row for each identifier of the adaptation's airports, 12 bytes of name
    and two positions) when the cutoff's buffers are first made; a cutoff allocates nothing for it (OA-REG-081).
  - **Not in this row.** The check does not draw a plan for a track whose plan is not active or departed, does not use the
    plan's callsign, and does not look for the aircraft between the airports when the route is not resolved: a corridor along
    the line from departure to arrival would confirm many of the 128 plans above and would admit more of the picks the address
    refused; it is not made here. Nor does it draw the procedure the snapshot lacks, or the straight leg from the last
    point to the airport that a plan states without naming a procedure.
  - **Tests.** `tools/oa-regional-session/src/plan_confirm_tests.rs` (the decision, the table of a cutoff, the buckets) and
    `tools/oa-regional-session/src/code_confirm_session_tests.rs` (through the real session: a code join on the corridor
    is drawn and its route judged; just outside it is not; an unresolved route near the departure airport is confirmed and
    far from it not; a level the plan does not state is not; a confirmed join that leaves the corridor or whose level stops
    fitting is unconfirmed at the next cutoff and counted; an address join is unaffected; a pick the address refused is
    measured and never drawn; the live run, the replay of its log and a second runtime agree; the reserved size is constant).
- **OA-FLT-085** Route conformance (OA-FLT-059, OA-FLT-062) makes no lateral judgement of a track while it is in a
  vectored segment: the stretch of the route from the point before an open or vector procedure leg to the next point the
  route names, where the route has no path (OA-RTE-016; ARINC 424 section 5.21 names the leg kinds). A straight line
  through such a segment is no corridor, so an aircraft on radar vectors there is neither on the route nor off it.
  - **The segment.** A point whose converted route marks it as following an open or vector leg
    (`CONNECTED_AFTER_VECTORS`) is the end of a segment that begins at the point before it. A track is in the segment from
    the first update whose nearest point of the route is on the leg that begins at the segment's start point (a track at
    that point is read as on the leg that begins there, as the active leg is, `active_leg.rs`). It leaves the segment only
    when its nearest candidate is beyond the segment's end point and the track is back within the lateral limit of the
    route there (its distance less its radius not over the limit): at the end point itself it is still in the segment, and
    a vectored track wide of the line, nearest the leg after the segment but outside the limit, has not rejoined and stays
    in it. The update on which it leaves is judged as normal. A vectored track that wanders nearer an earlier leg stays in
    the segment too. A track whose updates are never nearest the leg that starts the segment is never marked as in it
    (a very short segment can be crossed between two updates). A point unjoined for another reason (a route's first
    point, IF, CF, AF, RF, HA, HF, PI) marks no segment: CF and the legs like it are defined courses and the straight line
    is a fair corridor for them.
  - **What is said.** Each update in the segment is `NotJudged` with the reason `InVectors`, counted by that reason
    (`in a segment after vectors` in the whole-NAS report) and shown as no judgement, never as no alert. No distance is
    given and no position or path is invented for the gap. Counts of consecutive updates restart, as for any update not
    judged. A raised alert stays raised through the segment and ends only as OA-FLT-059 says, after the end point. A
    changed route forgets the segment.
  - **What is not changed.** Level conformance (OA-DSP-118) is a separate check and goes on throughout. The plan position
    check of code joins (OA-FLT-084) is unchanged: a vectored track stays unconfirmed where it is outside the corridor. The
    active leg of a flight with no source cursor (OA-REG-073) has no leg in the segment, as conformance does not judge it.
    The limit, the counts and the gap of a run are the settings of OA-FLT-062 and are not touched.
  - **Memory.** One byte of the library's memory for each track (it fits the padding of the record, so the record is no
    larger) and one scratch of 256 flags for the session.
  - **Verification.** `crates/oa-route-conform/tests/vectors.rs` (the entry, the inside, the end point, an instant past
    it, the limit after it, a raised alert, a changed route, short and absent flags, the last point, two segments);
    `tools/oa-regional-session/src/route_conform_vectors_tests.rs` (the session's lookup of the flags and its decisions
    through and after the segment); `active_leg.rs` (no leg in the segment).

- **OA-FLT-086** A departure release (JO 7110.65 4-3-4) is an entry on the selected flight, kept in a table of at most
  64 flights by GUFI with the unit, the time and a state: `DEPARTURE RELEASE` (a, "released"), `DEPARTURE HOLD [minutes]`
  (b, hold for release, with the expected delay the controller states), `DEPARTURE TIME minutes` (c, released for
  departure that many minutes after the entry), `DEPARTURE VOID minutes` (f, the clearance is void that many minutes
  after the entry; the status reads void at that time) and `DEPARTURE WITHDRAW`. A hold, a release time and a void time
  are entries of the release, so each is audited and time-bound. It applies only to a flight whose plan state is proposed
  or active, is refused for another position's flight, a flight already released or held, a void or withdraw with no
  release, and a row is forgotten once its flight departs. No net reads it. Not built, and why: EDCT windows (d) and
  call for release (e) read an external traffic management time we do not take as an input. The aircraft and departure
  list is 13-1-5, which is a different paragraph.
  - **Tests.** `track_control_tests.rs` (`a_departure_release_is_made_for_a_flight_not_yet_departed_and_withdrawn_or_repeated_by_state`,
    `a_hold_a_release_time_and_a_void_time_follow_4_3_4_and_the_status_is_read_at_a_time`,
    `the_release_table_holds_sixty_four_and_forgets_the_flights_that_have_gone`); `operator_track_control.rs`
    (`a_departure_release_is_taken_once_and_withdrawn`).
- **OA-FLT-087** The console says when each held aircraft reaches the fix of its hold, and the strip says what is not entered
  for the hold from 5 minutes before (`hold_fix_time.rs`, `hold_watch.rs`).
  - **Source.** JO 7110.65BB, Change 3, paragraph 4-6-1: "When delay is expected, issue items in subparagraphs a and b at
    least 5 minutes before the aircraft is estimated to reach the clearance limit. If the traffic situation requires holding
    an aircraft that is less than 5 minutes from the holding fix, issue these items immediately." It was read from a copy,
    since the FAA's site refuses automated reads. The subparagraphs were not read, so which items they hold is open here,
    and the text is to be checked against edition CC.
  - **The time.** The trajectory library's: the distance along the stored route to the fix, at the present groundspeed. It has
    no wind and no slowing for the hold, so an aircraft that slows arrives later. The leg the aircraft is on is the source's,
    or derived from its track as for the conflict probe (OA-REG-073), which needs route conformance. When the way to the fix
    is not known (no leg, vectors before the fix, or the fix twice on the route), the time is `NOT BEFORE`: the straight line
    to the fix at the present speed. A fix not on the route, no usable route, no track, an old one or one with no speed gives
    `TIME NOT KNOWN`.
  - **`HOLDS`.** Each line ends with `FIX IN 4M`, `FIX NOT BEFORE 4M`, `FIX REACHED`, `FIX TIME NOT KNOWN: ` and why, or
    `FIX TIME AT NEXT FRAME` for a hold entered since the last. The hold list of the presentation frame does not have it.
  - **The strip.** `UAL123 KUBBS IN 4M: NO EFC ENTERED` (`NO ALT ENTERED`, `NO EFC OR ALT ENTERED`), in the holds notice (OA-DSP-125).
    It says what is not entered. It does not say that an instruction was not issued, or that one is due: the session does not
    know what was said, and an EFC is not given when no delay is expected.
  - **From when, until when.** From the first cutoff with the time inside 5 minutes, or with none known, so a hold entered inside
    them is told of at the first cutoff after it. A time once known stands while there is no newer one. The row then stays,
    wherever the estimate goes, until the item is entered, the aircraft reaches the fix or the hold is cancelled. The
    fix is reached within 2 NM of it (ours), or when an aircraft inside the 5 minutes is past it on its route.
  - **Several.** The hold told of longest is named and the others are counted: `+2 IN HOLDS`.
  - **Not told.** A flight that nears the last fix of its route with no hold entered. The session does not know its clearance
    limit, so no row about it means that nothing was checked, not that all is well.
  - **Not covered.** The leg times by altitude, which are the pilot's; the report of arrival delays of 30 minutes (4-6-3 b),
    which is the facility's. The time before an EFC at which it is due stays the run's option, ours (OA-FLT-061).
  - **Rules.** Session rules 8 (OA-REG-136). Without the hold limits, or with every hold entered in full, frames are unchanged.
  - **Memory and work.** One row of about 80 bytes a hold. One pass over the tracks a cutoff, and for each held one a trajectory.
  - **Tests.** `hold_fix_time_tests.rs`; `hold_watch_tests.rs`; `runtime/hold_entries_tests.rs`; `tests/operator_holds.rs`
    (`a_hold_with_no_efc_is_told_of_from_five_minutes_before_the_fix_until_the_efc_is_entered`).
- **OA-FLT-091** A level bust judged against an altitude that reached us late is told only once the feed has been heard
  as of the leaving (row w5-03; a child of OA-DSP-118, whose decision is unchanged).
  - **Why.** The SFDPS feed reaches us about a minute after the time it states, so a new altitude given before an
    aircraft left the old one is often not here yet when the aircraft has left it.
  - **Which altitude.** The one in force for the flight, when its message stated a time before it reached us. An entry of
    a controller of this session is stamped as it is made and is judged at once.
  - **Heard.** The newest source time of any flight message is at or after the first update of the departure that was
    outside the tolerance. Until then the tag, the strip line and the count wait. They come 90 s after that update at the
    latest (`LIVE_MAX_AGE_NS`), so a feed that stops hides nothing. An aircraft back within the tolerance, or a new
    altitude, in the meantime raises nothing.
  - **Altitude no longer given.** While a bust waits, the flight's altitude can stop being given: its messages
    stopped, a callsign in conflict, a second claimant, a filter begun again. The bust is then judged against the
    altitude the aircraft left. Back within the tolerance, it ends. Else it is told at the 90 s, and stands until the
    aircraft is back within the tolerance, another altitude is given, the aircraft is on the ground or gone, or 60 s
    after it was told, whichever is first.
  - **Limits.** A true level bust is told up to 90 s later on a late feed. A bust that waits is lost when its
    track leaves the list. The feed is not in strict order: a message
    with a newer source time can arrive before the one that states the altitude, and the bust is then told until that
    one arrives. Where a second flight feed with a shorter delay is read, its messages end the wait too. An altitude
    entered at the source after the aircraft left is still told. Ours.
  - **Tests.** `runtime/transaction_tests/level_bust_tests.rs`.

- **OA-FLT-090** A plan that is only proposed does not take an aircraft from the plan it is flying (row w5-03).
  - **Which plan the address names.** Of the live plans that state an address, the active and departed ones decide when
    there is any, and proposed ones beside them do not count: one of them is the track's, two or more leave it open. With
    none under way, a proposed plan is named only when it is the only plan at the address and the track reports, now, the
    discrete code that plan was assigned; a departure clearance gives the code, so the aircraft about to fly the plan
    reports it. Otherwise the proposed plan takes no address join and refuses or hides no other plan's code join. For a
    tag, a proposed plan beside one under way is no other flight; two proposed plans at an address still count as
    another flight. Ours.
  - **Where.** No proposed plan is drawn on an aircraft, named by its address or not: only an active or departed one
    is. The join of the cutoff and the tags apply the rule above. The flight view of an address, which commands by
    callsign, the emergency marks and the point-outs read, applies only "under way before proposed": it still finds a
    proposed plan that is the only one at its address, with a code or without. A point-out of a plan under way counts
    the plans under way at its address.
  - **A plan held.** Whether an aircraft has a plan does not change: every live plan that states its address counts, so
    no conflict alert is lost (OA-FLT-083).
  - **The interface.** The join by address is given only for the plan the engine draws on the track. A plan that states
    the track's address and is not that one is given as unconfirmed (`JOIN_ADDRESS_UNCONFIRMED`), with the key; the
    alert position counts it only when the aircraft has no other plan, and then as it does an address join.
  - **Limits.** A proposed plan, with a code or without, is drawn on no aircraft until the feed calls it active.
  - **Tests.** `plan_join_tests.rs`, `runtime/transaction_tests/beacon_join_tests.rs`, `alert_position.rs`.
- **OA-FLT-092** A plan nobody ends gives way, and gives its place in a full table (row w5-03). Ours.
  - **Why.** The feed does not say of every flight that it is over: one that left a center is last stated active, or
    only goes quiet. Its plan states the aircraft's address beside the plan the aircraft flies next.
  - **Silence** is counted in time the flight feed was heard: from the later of the plan's own last message and the
    feed's last return after a minute without one, to the feed's newest message. Controller entries, the neighbor link
    and NAM messages move neither.
  - **Gives way.** Of the plans under way that state one address, those quiet for more than 20 minutes do not count
    beside one heard within them. Two heard stay open, however far apart. With none heard all count. A plan a unit of
    the facility owns or is offered, or that a controller entered flight data on, always counts. It applies where
    OA-FLT-090 does.
  - **On a beacon code** a quiet plan still counts: passing over it there put two more plans on the wrong aircraft at
    ZDC in the measured hour.
  - **Its place.** No plan is removed for its silence alone. Where a new live plan meets a full table and no dropped
    flight gives way (OA-FLT-089), the plan under way quiet the longest, and for more than two hours, is removed. It
    stays when a unit of the facility owns it or is offered it, when a controller entered flight data on it, when a
    track is joined to it, tagged with it or coasts for it, when a tag waits for its target, when it is on hold or in an
    open point-out, and while another center's copy of it is only proposed. With no such plan the new one is refused and
    told. The removal is logged and counted, and the flight is listed with the flights not taken.
  - **Measured.** The longest silence in a plan a center was controlling was 1,130 s, over one day of two centers.
  - **Rules.** Session rules 11 (OA-REG-136). A log of earlier rules is replayed with neither; entries are remembered
    under any rules.
  - **Limits.** A removed flight comes back only with a message that states its plan proposed or active, and with none
    of what was held of it. For 10 minutes
    after, the strip counts it as a flight not taken; it does not name it.
  - **Tests.** `flight/silent_tests.rs`, `plan_join_tests.rs`, `runtime/silent_plans_tests.rs`.
- **OA-FLT-093** A code join is not confirmed where the track says another flight's callsign (row w5-03). Ours.
  - **Why.** A beacon code is held by one plan at a time only as far as the plans in the table say: a plan quiet for
    hours kept a code that two other aircraft then squawked, and their place confirmed it. An aircraft says its
    flight's callsign itself.
  - **The rule.** Where the check of OA-FLT-084 would confirm a code join and the callsign the track holds (OA-REG-085)
    is not the plan's, the join is unconfirmed (`another name`): as for a place that does not fit, no plan is drawn or
    judged from it, and it keeps the effect of OA-FLT-083 only. The check is made at each cutoff.
  - **No name yet.** A track that holds no callsign is not confirmed (`no name yet`) until it has held none for 30 s
    (`NAME_WAIT_NS`); from then on it is an aircraft that says none, and the place decides. The 30 s begin when the
    tracker first shows the track, and again when a name it held is taken from it (a move not yet confirmed, a restarted
    filter, two names in turn). They are kept in the session state. The 30 s are ours.
  - **The same flight.** One rule (`callsign.rs`), read also by OA-FLT-095 and by the name check of a flight's block:
    blanks, letter case, zeros that pad the flight number and a priority prefix, `L` or `T`, before a callsign of
    three characters or more on one side only make no other flight. A plan with no callsign contradicts nothing.
  - **The same number.** A code or an address is refused only where the two names are also not of the same number: all
    the digits of a name in order, without the zeros in front. Two names whose numbers are equal and have two digits or
    more are not taken for two flights. An operator may file its three-letter designator and say its two-letter one, or
    file its own and say the registration, with the flight's number in both, and the right aircraft was refused. Given
    up: two operators' flights of one number, on one code, in one place, are not told apart. A flight's block still asks
    for the same name.
  - **Rules.** Session rules 16 (OA-REG-136). A log of earlier rules is replayed with the rule, and says so where it
    kept a join from being confirmed.
  - **Limits.** A wrong aircraft that says no callsign for 30 s, or one set to the plan's, is not told apart. The
    right one is drawn 30 s later where it has not said its name.
  - **Tests.** `callsign.rs`, `code_confirm_session_tests.rs`.
- **OA-FLT-094** The positions of a session with a sector config are the config's, and a position may act on a flight
  when it holds the sector that owns it (`oa-regional-session`, `positions.rs`, `commands/authority.rs`). Without
  `--sector-config` the positions are the two fixed ones and nothing changes.
  - **Numbers.** A position is named by its number, from 1, in the order the config declares the positions; the sector
    of a handoff offer, a point-out request or cancel by the order of the sectors. The console, the entry requests and
    the local audit registry take every number the config has, at most 128 of each; a config with more is refused at
    the start. A person may type the name where an entry takes the number (`ACTOR`, the sign-ins, the handoff and
    point-out entries); a word of digits only is a number, and the request on the wire carries the number.
  - **Names.** The feed states a unit and a sector apart; a config names the two together (`ZDC32`).
  - **Authority.** Altitude, handoff, point-out, track and intruder-suppression entries are held to the sector plan as
    it is now (OA-FLT-063): a sector that moves takes the authority with it, an offered sector's holder accepts or takes
    the flight, and a point-out is answered by the holder of the sector asked. A sector that is no row of the config,
    as of another center, gives no position authority, and an owner in doubt none, each with its reason.
  - **Ownership stays with sectors.** What is written as owner, offered or accepted, and as the ends of a point-out, is
    the sector's unit, never the position's name.
  - **Record.** An accepted entry's audit record adds the position, the sector acted for and the controller signed in.
  - **Restart and replay.** The state holds the sector plan, so a restart and a standby keep every authority.
  - **Places that name a position or sector.** The console's own sector scope, the alert lists, the emergency passes,
    the neighbour entries, the ownership line and the owner a display is sent compare and name a feed unit as the
    config writes it; an emergency pass is said by the position that holds the sector. With a sector config the
    flight feed's codes of our own facility in a neighbor session are the option's and what each config sector's name
    starts with (OA-IFC-033).
  - **Limits.** A display is told the list of the config's positions and sectors (OA-DIF-066); the reference display
    does not draw it. Without a sign-in registry a position is the number typed. The feed's next statement of a controlling unit
    replaces what an entry made of it. The pilots' positions of a training scenario are 1 and 2.
  - **Tests.** `tests/real_positions.rs`, `runtime/plan_state_tests.rs`.
- **OA-FLT-095** A plan's address does not join a track that the session's own evidence shows to be another flight's
  aircraft (row w5-03, `plan_join.rs`): the track says a callsign that is not the plan's **and** reports a discrete code
  that is not the plan's. Both are needed: a pilot may set a wrong name or set a new code late. The plan then joins as a
  plan that states no address does (OA-FLT-083): by its code, and the track at the address has no plan by it.
  - **Same flight.** As in OA-FLT-093, the same number too: an operator may say another designator or the registration,
    and two operators' flights of one number on one code are then not told apart. A track that says no name is no other
    flight's. A flight's block is drawn only where the track says the plan's name (the first part of that rule, not the
    number); a name not said shows nothing there.
  - **Entries.** The track has no flight to select, so an entry on it is refused and changes nothing.
  - **The plan's code.** A plan with no assigned code is never refused. The code the assignment replaced still counts as
    the plan's for 60 s. A track's code counts whether given now or longer ago; two sources at odds give none.
  - **Each frame.** It is judged at every cutoff and holds nothing: the address joins again when either stops.
  - **Limits.** Only one earlier code is kept. Where two plans state the address and one is refused, the track keeps the other's claim. ERAM's own ADS-B address is
    not read. Named in the log as session rules 17: a replay of an earlier log joins no such address and says so.
  - **Tests.** `plan_join_tests.rs`, `runtime/transaction_tests/refused_address_tests.rs`.
- **OA-FLT-096** A message of the flight feed with no plan status starts an active flight when the table holds none of
  its GUFI (row w5-03), if it is a track message (source `TH`) with a known controlling unit, or carries a handoff
  event of INITIATION with a known receiving unit or of ACCEPTANCE with a known accepting unit: the centre works it,
  and the message that stated its status was not received (`oa-flight-sfdps/src/feed.rs`, `flight/memory.rs`). The start
  goes before the message's other operations, so the offer or the acceptance is recorded on the flight it starts
  (OA-FLT-088). A flight that ended in the session (completed, cancelled or dropped, held at the time or not) is never
  started this way. For a flight held, such a message's start says only that the source still reports it.
  - **Limits.** The session keeps 65,536 ended flights; with the list full none is started. A message with a status that
    cannot be read starts none, and neither does a retraction, an update, a failure or a take of control, or a track
    message with no controlling unit and no such handoff. The flight has no plan identifier until a status states one,
    and one started by a handoff has no owner until a message states one.
  - **Tests.** `flight/memory.rs`, `oa-regional-input` `recordings/status.rs`.

- **OA-FLT-097** An unconfirmed code join is not offered where the track says another flight's callsign (row w5-03). Ours.
  The presentation interface gives such a plan as not joined to a track, with no key. Another flight's callsign is as in
  OA-FLT-093. A track that says none, or none yet, is offered the join as before. The join itself stands: the conflict
  alert still takes the track as one with a plan (OA-FLT-083), and an alert of the aircraft is marked and ordered for a
  position as with the join offered (OA-DSP-203), the aircraft counting as one whose match is not confirmed.
  - **What it gives up.** An aircraft that broadcasts another registration or callsign than its plan's, with another
    number, is not offered its plan, though it may be the plan's aircraft.
  - **Replay.** A log of rules before 18 is replayed under this rule, and the replay says so when it withheld a join.

- **OA-FLT-098** A session on a terminal facility's adaptation (OA-ASP-084) takes the plans of its parent centers (row
  w5-03). Ours. A flight is taken while a parent center holds a view of it and one of: a handoff or control message of a
  parent names one of the facility's units, as `(center, unit)`, as receiving, accepting, transferring or controlling; or
  its plan begins or ends at an airport the facility serves. The view used is that of the center that named a unit of
  ours, else the one already used, else the first listed parent's, of those whose plan has not ended; with none left the
  ended view stays. A view handed out keeps its center. Nothing is owned by the facility until the feed or an entry says
  so. A message that starts a flight (OA-FLT-096) counts as any other. The strip says while plans are held and none is
  taken (`oa-regional-session/src/flight/terminal.rs`, `runtime/rules.rs`).
  - **Replay.** Rules 20. A log of earlier rules on such an adaptation is replayed as a session of its first parent.
  - **Limits.** No plan is had of a flight the centers hold none for, as most VFR ones. A flight keyed by no GUFI is not
    taken. A handoff message with no plan status, of a parent that has no view of a flight already held, is remembered and
    takes effect when that parent states one. A center's session does what it did.
  - **Tests.** `flight/terminal.rs`, `session_centre_tests.rs`.
