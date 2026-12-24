# Shedding non-safety work on battery power or late frames (row w5-13)

The engine may run on a host that has lost mains power and is on a battery, or on a host whose frames
are late. This document says what the engine does then: it stops the work that is not safety, in a fixed
order, and says so on the display, and it never stops, slows or changes the work that is. Part 1 is this
mechanism and its drill; part 2, below, is the node network. How long a battery lasts, and what the
technician does, is not decided here.

Requirements: OA-REG-117 to OA-REG-124, OA-DIF-049 to OA-DIF-052. Messages MSG-743 to MSG-746. Hazards:
HZ-CA-001 (a shed must never touch a net) and HZ-DISPLAY-004 (the status). No hazard was added. HZ-CA-001
already holds the 160 verification refs `oa-trace` allows a hazard, so OA-REG-117, 118, 119, 123 and 124, which guard it,
are filed under HZ-DISPLAY-004 until a slot is freed there (each says so in its rationale).

## The one list

`tools/oa-regional-session/src/frame_work.rs` holds `FrameWork`, one entry for each piece of work of a
frame and of the shell round it. `class()` is the one place a piece is safety or non-safety. A piece that
is on neither list is safety. Each piece that runs in the frame begins with `admit(FrameWork::X)`, which
answers true for every safety piece and, for a non-safety piece, false while it is shed. A test reads the
source and fails if the call of a non-safety piece does not sit under its own `admit`.

Safety (26): source shares, refusals, applying events, the frame's setup, feed and host statuses,
tracking, the separation verdicts, the conflict alert, MSAW, the area proximity net, the final monitor,
CRDA, the wake cue, the mode C intruder alert, alert marks, emergencies, aural alerts, flight rows,
controller views, flight data, the special use area status, the view commands (a controller must be able to change range, centre and profile on battery), the scope build, the frame assembly, the input
log and the frame archive.

Non-safety, in the order they are shed:

| Rank | Name in the status | Pieces |
|---|---|---|
| 0 | STATS | the rate histograms, the tracker counters, the conflict alert onset ledger, the scale and identity measurements |
| 1 | ADSB | the description the ADS-B check writes |
| 2 | QUAR | the description of each input set aside |
| 3 | PROBE | the conflict probe |

Of the 34 entries (26 safety, 8 non-safety), the area proximity net is not provided in this engine (no work runs under it), the
tracker counters, scale and identity measurements run only in the offline measuring tools, and the input
log and the frame archive run in the shell, which `input_log_tests.rs` (OA-REG-077) allows to lend the
runtime to nothing but the logged input function. Those six are in the list for their class alone and
`in_frame()` is false for them.

## When work is shed

Only from the log, so a replay sheds the same pieces in the same frames (the engine reads no clock).

- A `Power` record (input log tag 49: on mains or not, the runtime left in seconds) is written by the shell
  when the host's power changes. While on battery every non-safety piece is skipped.
- A late frame (the `HostNotice` of class 3, OA-REG-111) sheds one more rank each frame it stands, from
  rank 0 to all four. The notice clears after three on-time frames (`LATE_CLEAR_FRAMES`); after that one
  rank is restored at each frame. The brief did not say whether the restore starts at the clear or after
  three more frames: it starts at the clear.
- Each frame carries the set of pieces it skipped and a running count for each piece (`RegionalFrame::shed`).

The shell reads `/sys/class/power_supply/*`: a `Mains` or `UPS` entry with `online`, a `Battery` or `UPS`
entry with `time_to_empty_now`, else `energy_now` over `power_now`, in whole minutes. `--power-status DIR`
reads another directory in the same layout. A directory with no mains entry is mains with no status. The
engine starts as on mains, so a host on mains writes no record, and a console on a host with none of this
is the bytes it was. A record is written when mains is lost or returns and when the minutes left change.
This differs from the brief's "once at start" so that no log of a host on mains changes.

## What the display is told

Status kind 25 (`STATUS_SHED`), required, no next step: subject 0 `ON BATTERY 45 MIN, SHED: STATS
ADSB QUAR PROBE` (MSG-743; `UNDER 1 MIN` MSG-746; `RUNTIME UNKNOWN` MSG-744), subject 1 `SHED: PROBE`
for late frames (MSG-745). A late frame sheds one more rank each frame, but the status is written only from the
frame that sheds the probe, the one piece a controller can see go (its predicted-entry and conflict probe
alerts); the ranks before it are shed without a status line, and are in the frame's skip set and counts. A
frame that shows nothing shed has none. The kit scenario `power_shed` records the nine states (the late notice
standing for four frames). The view commands (RANGE, CENTRE, PROFILE) are safety: a controller changes range and
centre on battery, and they are never refused.

## Order in a frame

Every non-safety piece runs after every safety piece, but for four that cannot move without changing
an output (the ledger runs only when a facility turns it on, so the drill's frames show the other three).
A test (`the_non_safety_work_that_runs_in_a_frame_runs_after_the_safety_work_but_for_the_two_that_cannot`)
names the pieces that begin early and fails on any other. The test name says two because the rate
histograms and the probe are the ones it requires to be early.

- Rate histograms. `note_pair` runs inside the application of the events and reads state the next
  statement overwrites (`surveillance.rs`, `note_baro_evidence`). Moving it after the nets needs a queue of up
  to one pair for each event and track, which changes the memory the engine reserves. It is gated where it is.
- The conflict alert onset ledger reads the alert table between the conflict alert and the development
  settings stage, and is gated where it is.
- The conflict probe. Its cycle is read by the frame assembly (`presentation.rs`, `probe_alerts`), so it
  cannot run after it; it already runs after every net, CRDA, the wake cue, the intruder alert and the
  flight rows. It also gives the special use area predicted-entry alerts (net 9), which are absent while it
  is shed.
- The description of each input set aside is made when the refusal is routed, during the application of the
  events: it is gated at the point it is stored. The queue and the strip's refused line stay.
- The ADS-B check's description moved to the end of the frame. That is the one piece the order moved.

## The drill

`tools/oa-regional-session/tests/power_shed.rs`: the dense scale load (20 aircraft, 40 cutoffs, MSAW on)
twice through the real runtime and a real input log. Once on mains, once with a `Power` record before cutoff
11 (battery, 45 minutes) and a mains record before cutoff 26.

- Every safety output of each frame (tracks, flags, conflict alerts open, closed, lost for altitude and
  suppressed, MSAW and its markers, feeds, terrain inhibits, flight data, the final monitor, the controller
  views, every status but kind 25, and the alerts of the nets but the probe's) is the same in the two runs.
- Kind 25 stands in cutoffs 11 to 25 and in no other; the rate histograms take no pair in them; the probe
  cycle (every fifth frame) is absent in them; after cutoff 26 all of it is back.
- A replay of the log gives the same state digest for every frame, and the same counts.
- The time of each safety stage over the battery frames, against the same frames of the mains run, five
  rounds, with the rule of `tools/check_time_budgets.py` (median ratio 1.25 and every round 1.10 for a stage that is
  5 percent of the step or more; 1.40 and 1.20 from 1 percent; under 1 percent not judged). No stage
  failed. In the last run (medians of five rounds, summed over the 15 battery frames) the stages of 1 percent
  of the step or more were 0.98 to 1.13 of mains: frame assembly 4,324 us on mains, 4,866 us on battery (1.125,
  4.4 percent of the step, so judged at 1.40); declutter 27,898 and 27,697 us; raster of the controls redraw
  10,106 and 10,278 us; MSAW 887 and 901 us; scope build 1,010 and 1,017 us. The conflict probe fell from 38 to
  6 us. The drill prints the whole table. The host was shared with other work, so the figures move between runs.

The late-frame drill sets a notice at cutoff 8 and clears it at cutoff 20. It shows one more rank shed in
each of cutoffs 8 to 11 (all four from 11 to 19, with "SHED: PROBE" in cutoffs 11 to 19 and no status line
before), one rank restored in each of cutoffs 20 to 22, and nothing shed from 23, with every safety output and status (kind 24 apart) the same as on mains.

## Part 2: the node network

Requirements: OA-NOD-048 to OA-NOD-060, OA-REG-131 to OA-REG-134. With a node configured, its comparison lane and
peer link are not safety work and are shed first. The live lane, the controller's picture, is untouched. No product
program runs a node yet, so the node side is the state machine in `tools/oa-node-check` (`machine/power.rs`).

**Rank NODE.** A host that runs a node tells the session with the input `Node`, written to the log once at the start. NODE is then the first rank shed:
on battery it is named first (`SHED: NODE STATS ADSB QUAR PROBE`), and the first late frame sheds it and no piece.
It is not a `FrameWork` entry, since the work is outside the frame. A session never told has the four ranks and bytes
it had. `ShedFeed` (`src/shed.rs`) turns the session's shed state into the node's events; it begins from the
power the node was started with. A record of a node after the first cutoff is refused, and so is a log that holds one.

**Standalone.** `Event::Power` with mains lost puts the node standalone, a record of its log (tag 8). The live lane
takes every batch as on mains. The comparison lane freezes, adopts and revises nothing, every send is left out, and a
message that comes is dropped and counted, so peers see a silent member. The node says `Notice::Standalone` with the
reason, and `Notice::Rejoined` when mains is back.

**Return.** The link opens, what was owed goes out in window order, the node waits for its peers' summaries again
from that moment, and the skipped windows are adopted at the replay rate of the engine, shared with a revision. The first of them is adopted at the tick
after the return, so that the return and a timer that fires with it cannot make two shares at once. A member
not heard since the return is waited for once: after `ABSENT_NS` it is absent for every waiting window until it is heard.
A skipped
window older than a peer keeps is waited for from the return, so those share one wait, and the reports of the windows
ahead are asked for early, so that a round trip for each does not set the pace. A node restarted while it catches up
reads the return from its log, goes on at the replay rate and sends its checkpoints of the skipped windows again in
their order.

**A backlog longer than the lane.** The comparison lane holds the reports of 64 windows and drops those of any more.
The node does not rely on it for the backlog: every feed batch is in its log, it notes where the batches of each window
not yet adopted are, and before it signs a summary of a window the lane dropped it reads the window back, at most the
replay rate of windows in a tick. What it reads back is what the lane would have taken: a report measured more than
5 s ahead of the cutoff it came with is left out, by one rule asked once of each report. No node signs a summary that
lacks a report its log held, or lists one left out (check (t)).

**A log that does not give a window back.** Only the comparison ends. The live lane, the feed log, the live
checkpoints and their marks go on as they were. The node says `Notice::NotCompared` with the whole range, from the
first window skipped and not yet audited to the last one ready, which also closes the catch-up it had said, and is
standalone for that reason (`Alone::Log`) until it is started again: mains returning does not change it. Started again
on a disk that reads, it takes up from the first of those windows. A log that cannot be written is another thing and
still stops the node: the shell cannot do what a write asks. A read for a peer's question or for an audit that comes
back damaged stops the node, as it did before this work (OA-NOD-037).

**Rate and end.** The catch-up ends where the backlog really ends, also as it grows while it is worked off. No node
adopts more windows for one event than the replay rate, the newest among them, whatever made it late: battery, late
frames, a restart, or a member that kept it waiting. A window with three or more ready after it is late, and is taken
at that rate a tick, shared with a revision; at a node that has shed work every window counts to the tick's. What was owed goes out at most 8 of each kind a tick, in the order of the windows.

**What is owed an audit.** One rule, whatever the cause (`machine/unaudited.rs`). A window is compared with a peer when
the node held the peer's own checkpoint of it before the window left memory. One that leaves memory without it is owed an
audit with that peer, if the peer was a member for it. That is decided in one place, where windows leave memory: a
loss of power, a second loss, a peer that was silent before the first, late frames past what a node takes in, a cut
link and a restart decide nothing by themselves. For each peer the node keeps the first window owed, and only an audit
that covered the windows from there on moves it. The record is in the log (tag 10) whole at each change, with the window
up to which it was decided, so that a start decides the windows after it again from the checkpoints its log holds. The
audits begin when the last skipped window is adopted. A block an audit cannot cover (more bytes than a peer ever gives one
answer, or digests it no longer keeps) is passed over and stays owed.
After a silence longer than its memory, and after its own restart, a node also audits the blocks since the last window
it was at then, as before battery was thought of (OA-NOD-041). That is a question more, not a debt: it moves nothing in
the record and is not said.

What can never be paid is closed. Nobody can audit a block whose digests are let go of, seven days after, nor is there
anybody to audit with when a member was removed. The node then says once from when to when it was never compared with the
member, with the dates, and why (`Notice::NeverCompared`), writes that to its log (tag 11) and owes it no more, so that
one old debt does not keep it from ever saying that it has caught up. With a member that stays silent for weeks that is
said a day at a time.

**What a person is told.** `Notice::CatchingUp` when a backlog begins, also at a restart partway, with the number of
windows: that the comparison with the peers is not to be counted on. When the last is adopted, `Notice::CaughtUp` only if
every peer is heard, nothing is owed, and every window in memory but the newest is compared: adopted with the reports of
every member, and each peer's checkpoint of it made of the same reports. Two checkpoints of different reports say nothing
of each other, whatever they hold. Else `Notice::Owed` says which peers are not heard and from when an audit is owed with
whom, or, if neither, whose reports the node does not share, once each time that changes. Late frames that hold the lane
for longer than the node takes in its peers' checkpoints (130 windows, about 11 minutes) are said to have stopped the
comparison, and since when (`Notice::Stopped`). A log that could not be read back is said with a warning: started again on
a damaged log the node may not start, and its live lane stops with it. A window adopted while the node was catching up
names as missing only members not heard since its return.

**Restart.** The log says what the node last knew, not what is true now: mains may return while the node is down, and
no event reaches it. `Event::Start` therefore carries the host's power, and a node whose log differs acts on it as on
a change. Without this a node that crashed on battery and restarted after mains returned stayed standalone for good
(found with seed 123 and `--battery 1:30000:75000`).

**A log read by an older version.** A version from before this work knows none of these records. It reads a node's log to
the first record with tag 8, 9, 10 or 11 and cuts the rest off, and it cuts a session's log at the record of a node (tag 58)
in the same way; one that has the audit records (tags 55 and 56) refuses such a session's log instead. A log that holds one is not to be given to an older version.

**Late frames.** `Event::LateFrame`, separate from `Power` because it is a fact of one frame. Only the first of a node
is logged (tag 9), so that a node started from its log says it is catching up. It holds the comparison lane's step back through the next tick, for as long as frames are late: the node
network yields to the display. The windows held are adopted afterwards at the replay rate, never all at once, since a
burst after an overload could make frames late again.

**Simulator.** `--battery N:FROM:TO|end` and `--late N:FROM:TO` add the faults to any seed's plan; seeded plans never
make them. Check (s) holds a run to: nothing sent or adopted on battery, every skipped window adopted and published in
order within the bound of check (n) after the return; every window held by late frames is adopted within the same
bound of their end; for every window skipped on battery each healthy peer in reach gave its checkpoint or
an audit with it covered the window, within a bound made of those of checks (n) and (q); and, in every run, no node adopts more windows for one event than the replay
rate, nor from one of its ticks to the next once it has shed work, counted by the simulator and not by the node. Checks (g) and (h) excuse a late adoption only of a window that was ready before the span (battery
or late frames) ended and not yet overdue when it began.
The comparison lane adopts in order, so a current window cannot be adopted before the backlog ahead of it: check (o)
counts its 4 s from the later of the time it had every summary and the adoption of the last skipped or held window.
How long the backlog may take stays bounded by check (s). Check (b) gives a naming 60 s from the time the faults stop,
which in a run where a power or late fault ends after the others is that fault's end: until then a majority that needs
the node may not exist. A node on battery is not recorded as given the messages it
drops. Check (u) holds every run, whatever its faults, to the rule of what is owed: from the messages alone it works
out which window was compared with whom (`sim/compared.rs`).

**Measured** (toy engine unless said). With no power fault, 413 of 608 seeds have the trace they had before the change, and
so has one of four seeds with the regional engine. Of the other 195, 131 differ
only in what the nodes say and 64 in their messages too. The causes found are those OA-NOD-055 names, but not every one
of these seeds was followed to its cause. Over seeds 0 to 299, every check passes with
`--battery 1:30000:75000`, `1:40000:end`, `1:60000:90000` and `0:20000:110000`, with `--late 1:30000:60000`, and
with `--battery 1:30000:75000` while the node also crashes during the catch-up (`--crash 1:78000:3000`). Runs of 640 s
with 64 windows of memory, one node or the whole network on battery or late frames from 30 s to 450 s, each also with a
restart, are in `tests/sim_power.rs` (`--memory 64:640000`), and so is a run of 4.5 hours with two hours on battery, a
second loss while the node catches up and a crash.

## Not done

- A block of old claims that costs a peer more than a full bucket of answered bytes is passed over, owed and said
  (OA-NOD-041), until answers come in parts. It is not of power alone: a long cut-off of the network meets it first.
- No product program runs a node, so the node side is shown in the state machine and the simulator only.
- A read of the log for a peer's question or for an audit that comes back damaged still stops the whole node, its live
  lane with it (OA-NOD-037). Only a read for the node's own backlog ends the comparison alone.
- What the node owed its peers is held in memory: a restart while on battery loses the list, as a crash does.
- The shell's real wiring on a battery is exercised only with a directory of plain files, as the host here
  has no battery to remove.
- Whether the shell's `InputLog` and `FrameArchive` should ask the list is open (see above).
- The probe is shed whole: a probe cycle that is skipped is not made up the next frame.
