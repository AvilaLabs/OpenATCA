# Shedding non-safety work on battery power or late frames (row w5-13, part 1)

The engine may run on a host that has lost mains power and is on a battery, or on a host whose frames
are late. This document says what the engine does then: it stops the work that is not safety, in a fixed
order, and says so on the display, and it never stops, slows or changes the work that is. Part 1 is this
mechanism and its drill. How long a battery lasts, and what the technician does, is not decided here.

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

## Not done

- The shell's real wiring on a battery is exercised only with a directory of plain files, as the host here
  has no battery to remove.
- Whether the shell's `InputLog` and `FrameArchive` should ask the list is open (see above).
- The probe is shed whole: a probe cycle that is skipped is not made up the next frame.
