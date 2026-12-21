# Training mode (row w6-09)

A session is live or in training. In training the traffic is simulated, the pilots and a neighbouring position answer
the controller's entries after a stated delay, the scope says TRAINING on every frame, and a check keeps the run apart
from live traffic. It runs on the real display and the real engine: only the input and the answers are simulated.

Requirements: OA-TRN-001 to OA-TRN-020 (`docs/requirements/training.md`), OA-REG-125 to OA-REG-130, OA-DSP-193 to
OA-DSP-196. Messages MSG-759 to MSG-764. Hazard: HZ-DISPLAY-004 (the status; no hazard was added: its cause now names
a training session taken for a live one, as the shed work was filed under it for w5-13).

## What the FAA publishes, and what is ours

The FAA names training lessons on the STARS keyboard and the Tower Display Workstation in JO 3120.4S appendix D and
says the exact operator workflow is not in that order (`docs/DEMO_FIDELITY.md`, STARS-01). No public document gives the
interface of a training mode, what it shows, or how it is kept from live traffic. The design below is ours throughout.

## The mode

`oa-regional-console --training SCENARIO --out DIR` starts a training session; any other start is live. The mode is
the first record of the input log (`Training`, tag 50) and the runtime takes it once, before the first cutoff
(`SessionState` in `training.rs`). A second choice, or one after the first cutoff, is refused and the mode stands. A
replay of the log sets the mode from the record, so a log cannot be read in the mode it was not made in. The record is
valid only as the first of a log: the log reader, which every replay, resume, spare rebuild and bundle check uses,
refuses it anywhere else, and a log that begins with it is not resumed, followed, exported, verified or imported as a
live run. The spare judges a log being written only once its first record is whole.

## The traffic and the answers

`Trainer` (`training.rs`) holds one `oa-pilot-sim` pilot for each aircraft of the scenario. Each `NEXT` of the console
makes the next cutoff: the first at 1 s with the flights' plans, identity, altitude and owner, each later one a
second on, every aircraft reported with a stated accuracy and no noise. The simulator is not `oa-sensorsim`, which is a
measurement tool that no product program may link (`oa-trace` role rule); the pilot model is a product package
(`role = "product"`).

- `HEADING n`, `SPEED n` and `RESUME` are the pilot's words, typed for the selected flight with the demo's grammar; the
  pilot acts after 5 s and reads back on the console row.
- An assigned or interim altitude the engine accepted is flown by the pilot after the same 5 s.
- A handoff offered to position 1 or 2 is accepted by it 10 s later, as an ordinary command of that position queued
  for the cutoff that reaches the time. It is therefore in the input log, and a replay needs no simulator. It is not the
  controller's last entry: `UNDO` reverses what the controller entered before it.
- A pilot's word passes the same limits as any entry, so words typed without a step are refused past them and never end
  the session.

## The check

`LinkGuard` takes a declaration of each connection before it is opened and refuses it with a reason, counted:

| Mode | Refused |
|---|---|
| training | any live input (`--input`), any output to a live consumer (a bundle export of the run, the preferences file), any node-network link (a spare following the log) |
| live | any simulated input (a recording with a `SIMULATED` line), any word of the pilot |

The console has no live feed, live consumer or node link as an option today, so refusals happen where the seams are:
the start options, the recording read, `spare_rebuild::rebuild` and the bundle's export, verify and replay. A recording
is refused in one step, `live_recording_bytes`, which every reader takes from the file's bytes to its rows, so a
`SIMULATED` line anywhere refuses the whole file before a row is applied. A new input, output or link added
to the console is added with its declaration and its test (OA-TRN-005 states this as its residual risk).

## Kept apart

Settings and manifest say `mode TRAINING` and `traffic SIMULATED`; the first log record is `Training`; the device log
is `training.oalog`. Each is a different place a tool could be wrongly shown a training run as a live one. The
simulator also holds its traffic in memory as a recording marked `SIMULATED`; no file of it is written.

## Holes

- Refusals made before a session exists (options, spare, export) are counted by each tool's own guard and told on its
  terminal, not summed across the tools.
- The simulator has no pacing of its own: a run advances only when the controller steps it.
- A log whose training record was removed, and its digests made again, cannot be told from a live log.
- A display that does not know kind 26 draws no word; its report says so only if it sends one.
- Noise-free traffic and a neighbour that always accepts train the entries, not the faults of a real feed.
