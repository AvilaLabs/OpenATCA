# Track control, auto-acquisition areas and departure release (row w4-34)

This is the design of the controller operations on the track and on the departure: start, drop,
suspend, coast and free a track, auto-acquisition areas, and departure release. They are entries
through the display interface (row w2-73, `docs/interface/ENTRY_REQUEST.md`), with audit records
and replay. The lists and views that show them belong to the buyer.

## 1. The rule

No controller entry and no area file ever stops a live aircraft's reports from being tracked, drawn
or seen by the nets that cover unassociated aircraft. Track control changes association,
presentation and controller tracking. It never changes surveillance. No report is refused, held off
or counted as not acquired, and every operation works with the radar fusion on. Where the order
names an effect that would hide an aircraft, the engine does the controller's part (the association,
the block, the reminder) and leaves the aircraft on every net.

## 2. Sources

JO 7110.65BB, plain text, line numbers of the text file used to read it.

| Paragraph | Line | What the order says (short) | Covered by |
|---|---|---|---|
| 5-13-8 CONTROLLER INITIATED COAST TRACKS | 18449 | a) coast tracks only in flight plan aided (FLAT) mode, except a "free" coast track as a reminder that aircraft with no stored flight plan are under control; b) before a coast track, enter a departure message or progress report matching the aircraft's current position; c) as soon as practicable after the aircraft is in radar surveillance, start radar tracking | `TRACK COAST`, `TRACK FREE` |
| 5-14-4 SYSTEM REQUIREMENTS | 18529 | c) initiate a track/tag on all aircraft to the maximum extent possible | `TRACK START`, `TRACK START AT` |
| 5-14-8 TRACK SUSPEND FUNCTION | 18616 | use suspend only when data block overlap in holding patterns or near the final approach makes the situation unworkable; suspend tracks without automatic altitude readouts first | `TRACK SUSPEND` |
| 5-3-4 TERMINAL AUTOMATION SYSTEMS IDENTIFICATION METHODS | 14871 | a) an auto-acquired aircraft is identified when its data block is displayed and visible and the identity is confirmed or it is handed off with no CST, NAT, NT, AMB, OLD, AM or TRK in the block; b) use the block to keep identity unless in coast or displaced | `ACQ`, `--acquisition-file` |
| 4-3-4 DEPARTURE CLEARANCES | 11510 | a) departure release; b) hold for release, with the expected delay; c) release times; d) EDCT windows; e) call for release; f) clearance void times | `DEPARTURE ...` |
| 13-1-5 | 25322 | the aircraft list and the departure list; not a release | not used |

The coverage sweep's items: L03 suspend, L04 start, drop, free and coast, L05 departure release (the
sweep cited 13-1-5, which is the departure list, so the release is built from 4-3-4), L30
auto-acquisition areas, S05 the departure release alarm (aural, not built). Lists and views (L09,
L11, L13, D35, F09) are the buyer's.

## 3. The design

The tracker and `oa-track` are not changed, and no report passes any gate. `TrackControl`
(`tools/oa-regional-session/src/track_control.rs`) holds the entries and sits in the surveillance
state of the session. It holds per-aircraft marks (dropped, suspended, free), the set of aircraft the
automatic association has tagged (only with an area file), the start points, the coast tracks and the
release table. Once per frame, before the joins, the session ends the marks whose track ended or whose
dropped flight's plan changed, and tags the aircraft that are inside an area that is on. The joins of
flight to target (address and code, `plan_join.rs`) skip an aircraft the table calls unassociated.

Ownership: an entry that names an aircraft acts on the selected flight's aircraft. It is refused when
the flight table's owner is not the actor's position, when the owner is in doubt, or when there is no
flight; a flight whose owner is not stated may be entered for by either position. The check, the
track state and the table are read inside the entry, from the session's own tables, so a replay
reaches the same answer.

Order of an entry: validated by the shared value rules; decided (`decide`, which gives a numbered
refusal); audited (a `TRK-V1` record in the entry chain, a refusal too); applied (`apply`); echoed under
the request's display sequence. The input log holds the command (tag 42) and the area file's digest
(tag 43, a setup record).

## 4. Operations

| Entry | Effect | Refused when |
|---|---|---|
| `TRACK START` | associates the selected flight with the target again (5-14-4 c, 5-3-4); lifts a drop, a suspension or a free | another position owns the flight; owner in doubt; no flight; no live track; nothing to start; the target already carries another flight |
| `TRACK START AT lat,lon` | a start point: the first untagged target within 2 NM that reports is tagged by the automatic association (8 points, 60 s each); for a place with no track yet | point off the globe; points full |
| `TRACK TAG callsign key` | associates the named flight with the target of a key (5-14-4 c, 5-3-4 a), whatever the joins say: for a radar-only or Mode A-only aircraft with no address and no unique code that the controller has identified; see section 5 | another position owns the flight; owner in doubt; no live flight or two with the callsign; the flight not active or departed; no live track with the key; the target already carries another flight (or that flight); the flight already associated with a live track elsewhere (the message names that track's key); tags full |
| `TRACK TAG callsign AT lat,lon` | the same for the first target within 2 NM that reports (8 points, 60 s each) | as the tag, except the key and target checks, which are made when a target is taken; point off the globe; points full |
| `TRACK DROP` | ends the controller's tracking: flight association and the position's control released; see section 5 | ownership; no live track; already dropped; table full |
| `TRACK SUSPEND` | the data block is not drawn (5-14-8); presentation only | ownership; no live track; already suspended; table full |
| `TRACK FREE` | the track is kept without flight plan data (5-13-8 a); start reverses it | ownership; no live track; already free; table full |
| `TRACK COAST callsign lat,lon age speed` | a flight-plan-aided coast track for a flight not in surveillance (5-13-8); see section 6 | see section 6 |
| `DEPARTURE ...` | see section 7 | ownership; flight not waiting to depart; the state of the release |
| `ACQ area ON/OFF` | an area of the adapted file on or off | no file; no such area; already in that state; the last area on turned off |

## 5. What each does to the nets

- **Drop.** The flight's association with the target ends: the address and code joins skip the
  aircraft, so conflict alert, the route and level checks and the minimum conflict claim rule read it
  as they read any aircraft with no flight. It stays a track, is drawn, and is read by the nets that
  cover unassociated aircraft (the intruder alert reads it as an aircraft with no controlled track).
  There is no hold on its reports. If the joins would re-associate it at once (the plan still states
  its address or code), the association, not the reports, is held until the controller starts it or
  the plan's address or code changes; the console line is
  `TRACK DROPPED BY POSITION n`, and no "track lost" notice is raised. Conflict alert eligibility follows
  the existing join rules: an unassociated 1200-code pair is excluded, as it is for any aircraft.
  The flight's owner in the flight table is not changed (a handoff or a flight table entry does that);
  that is a stated limit of ours.
- **Suspend.** One flag in the frame (`DOUBT_BLOCK_SUSPENDED`) and one claims bit for the display;
  the display draws the symbol, the vector, the alert tags and the doubt tags and not the rest of the
  block. Tracking, association and every net are unchanged; a test compares the open conflict alerts,
  the intruder pairs, the tracks and the flights of a run with and without a suspend. The order's
  sequence (tracks without an automatic altitude readout first) is controller procedure; the engine
  states it and does not enforce it.
- **Free.** The scope shows the track as it shows one with no flight; the flight is unchanged for
  the nets and the aircraft stays selectable, so start can name it.
- **Start.** Returns the association and the block. It does not make a target that was never
  associated carry a named flight; the tag does.
- **Tag.** A selection cannot name a target that carries no flight, so the entry names the flight by
  callsign (the flight table's, as for a coast) and the target by key, or by a point. The tag is
  the association: the target carries the flight, is selectable, and conflict alert's plan predicate
  (`track_has_plan`) reads it as it reads a join, so a tagged radar-only track is eligible for the
  alerts a track with a plan is. It is a manual join in that the position check of a code join is
  not made: the controller identified the target. It lifts a drop and a free of the target and holds
  until a drop, a free, the end of the track or the flight's leaving the active and departed
  states; there is one tag per target and one per flight, and a second is refused, never moved. An
  automatic join that names another flight for the target is refused and counted
  (`tag_joins_refused`, once per frame it holds) and the tag is not overwritten; one that names the
  same flight agrees with it. The flight is read from the flight table in the entry, so a replay
  reaches the same answer.

## 6. Coast track

5-13-8 is about a coast track for a flight not in surveillance, flight plan aided. (b) needs a
departure message or progress report entered first and its position; (c) says to start radar tracking
as soon as the aircraft is in surveillance.

`TRACK COAST callsign lat,lon AGE seconds SPEED knots` names the flight by callsign (a flight not in
surveillance cannot be selected), the point of the report, how old it is, and the speed. The position
is carried along the flight's resolved route from the route store (`route.rs`, w2-51): the point of
the route nearest the report is the start, and the track advances at the speed over the time since the
report, stopping at the route's last point (and saying so). The plan's cruise speed is not kept by the
engine (the converted route holds only the procedure speeds of points), so the entry carries it.

It is refused when: the flight has a live track (the order's coast is for a flight not in
surveillance); no live flight, or more than one, has the callsign; the flight is another position's;
the flight is not active; the flight already has a coast track; 16 coast tracks are held; and, each
with its reason in words, the flight has no plan, no route in the store, a route that did not resolve,
a refused amendment that blocks the route, fewer than two points, or the report point is more than
25 NM from the route. It is handed over to surveillance, and removed, as soon as the plan's aircraft
has a track (c), counted.

It is drawn as a coast mark `CST callsign`, from an overlay (kind 12) that states the callsign, the
position, the age, the speed and the basis `FLAT ROUTE ESTIMATE`. Its position is an estimate: it is
not given to conflict alert or to the terrain warning as surveillance, and that is a stated limit of
ours, with the reason that the position is a forecast along a route, not a measurement. A coast track
is not forced on an aircraft with current surveillance.

## 7. Departure release (4-3-4)

The release is an entry with a state, not a status derived from a feed. 4-3-4 gives the controller
decisions, each time-bound and attributable to a position, and nothing in the feeds states them, so the
engine keeps a table of at most 64 releases keyed by GUFI: the state (Released, HoldForRelease,
Withdrawn), the unit and the time, the expected delay of a hold, a release time and a clearance void
time. `DEPARTURE RELEASE` is (a); `DEPARTURE HOLD [minutes]` is (b), a clearance not valid until
further instructions, with the delay the controller states; `DEPARTURE TIME minutes` is (c), the
earliest time the flight may depart; `DEPARTURE VOID minutes` is (f), the time after which the
authority to depart is withdrawn until a new release or release time; `DEPARTURE WITHDRAW` ends it. The
status is read at a time, so a release time not yet come and a void time passed read as such. It
applies only to a flight whose plan state is proposed or active; a row is forgotten when the flight
departs. No net reads it. Not built, with the reason: EDCT windows (d) and call for release (e) read a
traffic management time that is not an input of ours. The audible alarm (S05) and the lists that show
the table are the buyer's.

## 8. Auto-acquisition areas

Auto-acquisition is the automatic tagging of a target with its flight plan by beacon code (5-3-4 a).
It does not decide whether a target is tracked or shown. `--acquisition-file` names a file of at most
4,096 bytes with at most 16 areas of 3 to 16 vertices: `AREA name lat,lon lat,lon lat,lon ...`, with
`#` comments. A malformed area, a name that is not one to eight uppercase letters or digits, a repeated
name, a self-crossing polygon or a repeated vertex stops the start with the line and the reason.

With an area file loaded, an aircraft is tagged, and so reaches the address and code joins, once it is
inside an area that is on (or at a start point); outside every area it is tracked and shown
unassociated until the controller starts it. A tag lasts for the life of the track. With no file every
aircraft the joins can tag is tagged, as before. The file's digest is logged; a replay without the file
or under another one is refused. The table of tagged aircraft is reserved at the track capacity when
the file is installed, and only then. Area files are read by console sessions; the batch command line
does not take one.

## 9. Not done, and limits

- No change to the tracker. No report is refused.
- A drop does not change the flight's owner in the flight table.
- A tag is not a join, so the join tally does not count it; the tag count and the refused joins are the table's counts.
- The coast position is an estimate and is read by neither conflict alert nor the terrain warning.
- EDCT windows and call for release are not built (section 7).
- The batch command line takes no area file.
- Mutation tests, Kani and Miri are deferred.
