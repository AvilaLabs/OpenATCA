# The presentation frame

Version 1.0. This is the whole interface between the OpenATCA engine and a display. The engine
sends one frame for each update. A display reads it and draws it. The engine has already decided
everything the controller must see: which alerts are open, their order and grade, which aircraft
they mark, which standing statuses apply and in what rank, and every text with its message
number. A display decides only how to draw these. It may not reorder, merge, hide or reword
anything marked required.

The reference code is the crate `oa-display-interface` (encoder and decoder). This document is
the authority; the crate follows it. The test vectors in `docs/interface/vectors/` are frames a
display can use to check its own reader.

## 1. Conventions

- All integers are little-endian. `u8`, `u16`, `u32`, `u64` are unsigned; `i32`, `i64` are two's
  complement.
- Positions are degrees times 10^7 (`lat_e7`, `lon_e7`). Altitudes are feet. Speeds are
  millimetres per second (`east_mmps`, `north_mmps`); vertical rate is feet per minute. Times are
  nanoseconds since the Unix epoch (UTC).
- A value the engine does not hold is never sent as a default that reads as a fact. Each field
  that can be unknown has its own not-provided value, named where the field is defined and
  gathered in section 7. A display shows such a field as not provided.
- A fixed text field (callsign, identifiers) is ASCII padded with spaces to its width, or with
  zero bytes where the field says so.
- A text is one length byte (0 to 192) followed by that many printable ASCII bytes (0x20 to
  0x7E). A decoder refuses a text with any other byte or a longer length.
- A frame is complete in itself. A display draws the newest valid frame; it keeps no state the
  frame does not give it. It does not interpolate or fill a gap.

## 2. Frame layout

A frame is a 128-byte header followed by sections.

### 2.1 Header

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | magic | the bytes `OADF` |
| 4 | 2 | major | interface major version, 1 |
| 6 | 2 | minor | interface minor version: 1, 2 when the frame has the aural section (3.13), or 3 when it has the emergency section (3.14) |
| 8 | 4 | frame_len | length of the whole frame in bytes, header included |
| 12 | 4 | section_count | number of sections that follow |
| 16 | 8 | sequence | the engine's update number; one more each frame, and at least a million more at the first frame after a restart, so it is no count of frames |
| 24 | 8 | engine_time_ns | the engine time of the update (i64) |
| 32 | 32 | build_id | SHA-256 of the engine build text |
| 64 | 32 | adaptation | SHA-256 of the adaptation the engine runs on |
| 96 | 32 | digest | SHA-256 of the whole frame with these 32 bytes taken as zero |

A display computes the digest the same way and refuses the frame if it differs.

### 2.2 Section

Each section starts with an 8-byte section header.

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 2 | tag | which section (below) |
| 2 | 2 | flags | bit 0: the section is required; other bits are 0 |
| 4 | 4 | body_len | bytes after this header |

The body is a `u32` record count, then the records. Each record is a `u16` length followed by
that many bytes. A reader takes the fields it knows from the start of the record and skips any
bytes after them (a later minor version may add fields at the end). A record shorter than the
fields of its version is refused.

Sections come in strictly ascending tag order, one of each tag, so a frame from this version has
all ten, in this order, and an eleventh, the aural section, only while it has an event (3.13). Counts of
zero are written as a section with count 0.

| Tag | Section | Required |
|---|---|---|
| 1 | tracks | yes |
| 2 | flight data | no |
| 3 | alerts | yes |
| 4 | status | yes |
| 5 | lists | no |
| 6 | entry results | yes |
| 7 | routes | no |
| 8 | inhibit areas (minor 1) | no |
| 9 | picture facts (minor 1) | no |
| 10 | overlays (minor 1) | no |
| 11 | aural events (minor 2, written only while there is one) | no |
| 12 | not used: the conformance kit sends it as a section of an unknown tag | |
| 13 | marked emergencies (minor 3, written only while there is one) | no |

## 3. Records

Offsets are from the start of the record, after its two-byte length. A text field is shown as
`text` and takes 1 + its length bytes, at the end of the record.

### 3.1 Track (section 1), 54 bytes

| Off | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | key | aircraft address, or the radar handle when key_kind is 1 |
| 4 | 1 | key_kind | 0 address, 1 radar handle (no confirmed address): a key from 0x40000000 up |
| 5 | 4 | lat_e7 | i32 |
| 9 | 4 | lon_e7 | i32 |
| 13 | 4 | altitude_ft | i32; i32 minimum (not provided) when altitude_kind is 0 |
| 17 | 1 | altitude_kind | 0 unknown, 1 reported. An assigned level is never put here: it is in the flight record only |
| 18 | 4 | east_mmps | i32; i32 minimum when not provided (first report, or a track with no velocity report and fewer than four position reports spanning ten seconds: OA-TRK-453) |
| 22 | 4 | north_mmps | i32; same |
| 26 | 4 | vertical_rate_fpm | i32; i32 minimum when not provided |
| 30 | 8 | callsign | ASCII, space padded; all spaces if none |
| 38 | 2 | beacon_code | the four octal digits as a number; 0xFFFF when none |
| 40 | 1 | beacon_state | 0 none held, 1 current, 2 stale, 3 two sources disagree (no code is sent) |
| 41 | 1 | source_mix | 0xFF: not provided (the tracker keeps no per-track source set) |
| 42 | 4 | doubt | doubt bits (below) |
| 46 | 4 | r95_mm | 95 percent position radius, millimetres; 0xFFFFFFFF when not provided (first report) |
| 50 | 4 | meas_age_ms | age of the newest measurement; 0xFFFFFFFF if unknown |

Doubt bits 0 to 14 are the scope's own target flags, one for one, in this order: 0 coasting, 1
uncertain, 2 callsign conflict, 3 radar disagrees, 4 move unconfirmed, 5 identity unconfirmed, 6
low quality, 7 on the ground, 8 ground state unknown, 9 flight plan doubt, 10 measurement old, 11
measurement age unknown, 12 conflict alert inhibited, 13 duplicate code, 14 two aircraft
possible. Then 15 RCAP (the position radius is held to its cap), 16 reacquired, 17 radars split,
18 first report, 19 position doubt (the position check holds the reported position suspect: the scope's
`POS?`), 20 data block suspended (the controller suspended the block, JO 7110.65 5-14-8: a
presentation choice, not a doubt; a display draws the symbol, the vector and the alert and doubt tags and not the rest of
the block, and nothing else about the track changes). Bit 31 says bits 0 to 14 were not made for this frame (a profile that draws no
scope); the other bits are then the tracker's own. A set bit says the engine doubts that fact; a
display shows doubt and does not clear it.

A first report is an aircraft the tracker has not confirmed. It is sent after the confirmed tracks
with bit 18 set, its position and the age of the report, a blank callsign and no beacon code, and
its velocity, vertical rate and radius not provided.

### 3.2 Flight (section 2), 97 bytes

| Off | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | key | key of the joined track (the address, or for a code join the track's key), 0 for none |
| 4 | 16 | gufi | the flight's unique identifier, 16 bytes |
| 20 | 8 | callsign | space padded |
| 28 | 1 | join | 0 none, 1 by address, 2 by assigned beacon code with the position check confirming it, 3 by code not (yet) confirmed, 4 the plan states the address and is not the aircraft's |
| 29 | 1 | plan_state | the flight plan state number |
| 30 | 4 | assigned_ft | i32; 0x80000000 (i32 minimum) when not stated |
| 34 | 4 | interim_ft | same |
| 38 | 12 | departure | ASCII, zero padded |
| 50 | 12 | destination | ASCII, zero padded |
| 62 | 8 | owner | the controlling unit, zero padded; zeros when not stated |
| 70 | 1 | handoff_state | the hand-off state number |
| 71 | 8 | handoff_from | unit, zero padded |
| 79 | 8 | handoff_to | unit |
| 87 | 8 | handoff_accepted_by | unit |
| 95 | 1 | pointout | 1 when a point-out is open for the flight |
| 96 | 1 | doubt | the flight view's own doubt bits: a set bit means that field is known to be unknown |

A join by address (1) is one the plan states and the engine takes as that track's: the plan it
draws there. A join by code is the engine's own (OA-FLT-083, OA-FLT-084); a code join the position
check has not confirmed is sent as 3. A plan that states the address of the track the key names and
is not taken as that aircraft's is sent as 4 (OA-FLT-090): a display must not draw it as the
aircraft's, nor put its data on the track.

### 3.3 Alert (section 3), 40 bytes plus text

| Off | Size | Field | Meaning |
|---|---|---|---|
| 0 | 1 | net | 0 conflict alert, 1 terrain, 2 mode C intruder, 3 conflict probe, 4 level bust, 5 route conformance, 6 final monitor, 7 wake cue, 8 converging runway, 9 special use airspace, 10 emergency code |
| 1 | 4 | key_a | with key_b, key_c, net and start_ns, the alert's identity for its whole life |
| 5 | 4 | key_b | second aircraft, runway or area index, by net; 0 when none |
| 9 | 8 | start_ns | i64; the start of the alert (below) |
| 17 | 1 | grade | 0 net without grades; else 1 advisory, 2 caution, 3 warning |
| 18 | 1 | ack | 0 not acknowledged, 1 acknowledged, 2 suppressed (still open, still listed). An emergency code alert a controller has acknowledged (entry kind 56, `ENTRY_REQUEST.md`) is listed as 1 for as long as it stands, with its words and its start unchanged |
| 19 | 1 | flags | bit 0 required: every alert but a conflict probe result, which is a planning aid (`PRESENTATION_REPORT.md`, section 3); bit 1 the alert is this position's (below). The other bits are 0 and a reader ignores them |
| 20 | 2 | rank | place among the alerts of the same net, 0 first |
| 22 | 4 | mark_a | the aircraft the alert marks on the scope; 0 for none |
| 26 | 4 | mark_b | same |
| 30 | 4 | margin | i32; unit is the net's; i32 minimum when none |
| 34 | 2 | msg | message number of the text; 0 when it has none |
| 36 | 4 | key_c | third part of the identity: the second runway of a final monitor pair; 0 otherwise |
| 40 | text | text | the alert text |

Rank is per net. The engine ranks each net's alerts among themselves and imposes no order across
nets: a display that lists nets together orders them as its own design says, and may group them
for drawing only if every alert stays visible. The records are written net by net in the order of
the nets' numbers for conflict alert, terrain, final monitor, mode C intruder, level bust, route
conformance, wake cue, converging runway, conflict probe, special use airspace; that is the order
of the records and says nothing of urgency. Within a net:

- conflict alert: the order of the conflict list on the scope: higher grade first, then sooner
  time to loss, then longer open, and ties by alert order.
- terrain: the order of the terrain list on the scope: warnings and protection-lost before cautions,
  then sooner time to impact, longer open and lower aircraft address.
- final monitor: soonest to the runway entry first, then address.
- mode C intruder, level bust, route conformance, wake cue, converging runway: by the aircraft
  address (the controlled aircraft first for mode C).
- conflict probe and special use airspace: shortest time to loss first, those with none last, then
  by address. Only predicted losses and predicted losses with an unknown schedule are sent.

The position's alerts. When the engine knows which position the scope is, bit 1 of flags marks each alert
that is its own: it owns an aircraft of the alert, is being handed one, or is a party to a point-out of
one. An aircraft whose owner or hand-off is in doubt, that several flights claim or whose match with its
flight is not confirmed counts as its own, and so does an alert none of whose aircraft has a stated owner.
The order of conflict alert, terrain and mode C intruder then has the marked ones first within each grade
(for terrain within each of the two tiers), and is otherwise the order above; an alert of a higher grade
stays before one of a lower grade whoever owns it. When no position is known no alert is marked and the
order is the one above. Every alert is in the frame either way, and a display lists every alert it has room
for: one that shows a row count says how many marked alerts have no row.

Start. Conflict alert and terrain carry the engine's own start. The other nets keep none, so
start_ns is the engine time of the first update that published the alert, and stays the same for
as long as the alert stays open from update to update; an alert that is absent from one update and
back in the next starts again. A final monitor alert has no start of its own and is the same.

A conflict probe record is a planning answer and not a statement that a pair is safe. One with the text
`CA ALERT OPEN` and no time to loss is a pair the conflict-alert list shows now for which the probe predicts
no loss or did not evaluate it. A pair with no probe record can still alert: the probe predicts each aircraft by one climb rate,
where conflict alert tests a range of rates, and it holds nothing from one cycle to the next, where
conflict alert holds an alert and its minima for 120 s (OA-REG-073).

Identity by net. Conflict alert, mode C: the two aircraft. Probe: the two aircraft. Special use
airspace: key_a is the aircraft, key_b the area index and the text the area's designation. Final
monitor: key_a the aircraft, key_b and key_c the two runway ids, the text `<end>/<end>`, the end
names of the pair. Level bust and route conformance: the aircraft. Wake cue: follower, leader.
Converging runway: aircraft and pair.

Margin units: conflict alert, tenths of a second to loss; terrain, feet (negative below the
required clearance); final monitor, tenths of a second to runway entry; conflict probe and special
use airspace, tenths of a second to loss; mode C intruder, metres of predicted miss; wake cue,
metres of separation over the required value (negative when short). Other nets leave it at the
minimum.

Text: the conflict alert net carries the conflict list row (grade word, the two identities, `?`
when any doubt is set, and `SUPPRESSED` for a pair a controller suppressed); the row does not say
`OFF MAP` or `NO POSITION`, which depend on the map of the display and which the display adds to the
row it draws; terrain carries the terrain list row of the scope, in the engine's order, without the
place on the map; the emergency code net carries the aircraft's callsign (or address) and the engine's
words for the emergency (`EMERGENCY 7700`, `RADIO FAILURE 7600`, `HIJACK 7500`, `UAS LOST LINK 7400`, or the
`... ADS-B` words when only the ADS-B status states it, `docs/design/AURAL_ALERTS.md`), `key_b` being the
emergency's Mode 3/A code. A display that has the controller acknowledge one sends entry kind 56 with the aircraft and that code: the next frame lists the alert acknowledged and its sound stops, reason acknowledged (stop reason 1); a new code on the aircraft is a new alert and sounds again; the final monitor and special use airspace nets carry the text stated
above. Other alerts carry an empty text. These rows state aircraft identities and so are not
messages of the table (msg 0).

### 3.4 Status (section 4), 8 bytes plus text

| Off | Size | Field | Meaning |
|---|---|---|---|
| 0 | 2 | rank | place in the engine's ranking of the standing statuses, 0 first |
| 2 | 1 | kind | below |
| 3 | 1 | subject | which net, feed or notice of the kind; 0 when none; for kind 15 the set of functions named, a bit for each net by its index |
| 4 | 1 | flags | bit 0 required |
| 5 | 1 | next_step | 0 none, 1 report to the technician |
| 6 | 2 | msg | message number of the text; 0 when none |
| 8 | text | text | the status text |

Kinds: 1 picture frozen, 2 time inconsistent, 3 record incomplete, 4 net unavailable, 5 net also
unavailable, 6 probe degraded, 7 probe SUA, 8 feed, 9 surveillance lost, 10 raw fallback, 11 log
stopped, 12 log behind, 13 inhibit in force, 14 capacity notice (subject 1 the inputs set aside, 2 the tracks not shown, 3 the alert tracks lost, 4 the flights not taken for a full table), 15 not provided, 16 alert end
not audited, 17 point-out not recorded, 18 mode, 19 reduced separation, not required (subject 0 the count of tracks not eligible for it, subject 1 the basis in use and the
declarations on, written only when the host gave the settings), 20 display not presenting, 21 required items not presented, 22 flight data lost, 23 backup tracking, 24 host fault, 25 shed work, 26 training, 27 emergency not passed, 28 emergency check aircraft, 29 link to a neighbouring facility lost, 30 entry records not audited, 31 notice of the exchange with a neighbouring facility, 32 sectors on the legacy system. Statuses appear in rank order; a display draws them in that order and
may not drop a required one. Kinds 20, 21 and 22 are written only
while they stand, so a frame with neither is the bytes it always was (`PRESENTATION_REPORT.md`, section 6): kind
20 says a display that reported has stopped reporting what it presents, kind 21 that the newest report on time
named required items it did not present, and its text counts them by reason. A display that does not know a
kind shows the text of the status and does not drop it. Kind 22 says the flight feed is lost (it reported itself down, has sent nothing past its limit, or is disconnected): the plans,
amendments and ownership drawn may not be current (JO 7110.65 para 13-1-16). Its `subject` is the feed's place in the engine's
feed list (1), its text is the feed line, `FEED FLIGHT LOST - REPORT TO TECHNICIAN, AGE <age>`, and it is written in place of
the feed status (kind 8) of that feed, never beside it. A flight feed that is slow, has sent nothing yet or sent a bad message
is a kind 8 status as before. Every other feed's loss stays kind 8, with `subject` its place in the feed list (0 track, 1
flight, 2 route, 3 weather, 4 adaptation, 5 and up the notices of the radar fusion) and the feed's name in the text.
A frozen status means the picture is not being updated: a display
must show it however its other layers look. It is the engine's statement, and the engine states it in a frame: when the engine
publishes no frame, no status comes, and the display's own rule of section 8 applies. Kind 23 is written only by the backup's adapter (`tools/oa-dis-adapter`), while the dissimilar backup is the source of the picture because the main system is lost (LS-005): subject 0 is the loss and tells the controller to report to the technician (message 645), subject 1 says the backup's picture holds tracks and conflict alert only (646), and subject 2 that its alert work was incomplete in the cycle (647). The adapter marks everything the backup cannot give as not provided (section 7).
Kind 24 is written by the engine only while a condition of the host it runs on stands, so a frame from a host with none is the bytes it always was (`docs/design/OS_FAULTS.md`): subject 0 says the engine was restarted and the picture was absent for the time in the text (message 700), subject 1 that the host clock stepped forward or back by the amount in the text, so the wall times of the log are not reliable from then (701), and subject 2 that the engine's frames are late against their deadline, by the amount in the text (702). Each text tells the controller to report to the technician. Subject 3 says that no supervisor would end the engine if it hung (850) and subject 4 that no standby is there to go on if it is lost (851), each to the technician and until it is over; subject 5 says for 60 s that the session was started without a standby (852), which is no fault. Subjects 6 and 7 say for 60 s after an engine took a session over that updates of the feed are missing (880), and that the audit chain of the engine before was not carried on (881) or holds the counted records of entries that are not in force (882), each to the technician. Subject 8 says that the input log could not go on in a new file and goes on in the one it is in (841), to the technician and until it can. Subject 9 counts the frames that were longer than the stream takes, so that no display was sent them (884), to the technician, on the frames after and for 60 s past the last of them.

Kind 25 is written by the engine only while it has shed work, so a frame from an engine that sheds nothing is the bytes it always was (`docs/design/POWER_SHED.md`): subject 0 says the host is on battery, with the minutes the host says are left, or that it gives no figure (messages 743, 746 and 744), and subject 1 that late frames have shed the conflict probe (745), written only from the late frame that sheds it, since the ranks before it are not seen. On battery the text names what is shed, in order of its shedding, as `STATS ADSB QUAR PROBE`; for late frames it is `SHED: PROBE`. It is required and gives no next step: no alert, track or other status of the frame changes with it.

Kind 27 is written from the offer of a flight with a marked emergency (3.14) to a unit that is not of this facility, and still after that unit takes it, until the sending position enters that it has passed the emergency by voice, the flight is back or the mark ends, one for each flight due, under that flight's callsign whatever the mark is now called (`(PASS LIST FULL)` where the 32 places are taken): the link between facilities does not carry the mark or its details, so the text names the emergency, the unit and the sending position and controller, `EMERGENCY E1 ABC101 NOT SENT TO ZKC: SECTOR1 ALPHA PASS IT BY VOICE`. Kind 28 is written while something of a mark is to be checked: it came off its track (`E1 OFF TRACK 1204Z: FIND AIRCRAFT`, with `, WAITS FOR REPORT` before the colon while flag bit 7 of its record says so; several in one line with their count and every number it holds, those that wait after `WAIT FOR REPORT`, `subject` the first), its label changed or was dropped (`E1 NOW DAL202, WAS ABC101: CHECK AIRCRAFT`, or `E1 NOW ABC101 AGAIN: CHECK AIRCRAFT` where a flight of the same callsign is tied again), it went on a track by itself (`FOUND AGAIN` or `ON TRACK`), or it points to the same aircraft as another (`SAME AS E2`). For both, `subject` is the emergency's number (255 past it), required, no next step.

Kind 26 is written by the engine in every frame of a training session and in no other (`docs/design/TRAINING.md`): subject 0, the text `TRAINING` (message 763), required, no next step. It is the first status of the frame, so a display that draws the statuses in order draws it first; no alert, track or other status of the frame changes with it, and a frame of a live session is the bytes it always was.

Kind 29 is one status for each neighbouring facility whose link is lost (OA-DSP-197): the text `LINK <name> LOST - ALERT DATA MAY BE AFFECTED - REPORT TO TECHNICIAN` (message 765), required, `subject` counting the lost links from 0. It is not a banner line; the reference display says the lost links as the last part of the track-loss row, by name or by count (OA-DSP-198).

Kind 30 is written by the engine only while entry records are missing from the audit chain (OA-AUDIT-018): subject 0, the text `ENTRY NOT AUDITED n - REPORT TO TECHNICIAN` (message 827) with the count since the session began, required, next step 1. A display with no room for every line of its row may draw it without the next step. The records are the refusal of an entry or of a command, the refusal that follows a record already on the chain, a command that took effect at once, an expired take, and the expiry of an area set by hand. The count does not go down; once the controller has acknowledged it (request 144) the status is left out until another record is missing. No alert, track or other status of the frame changes with it, and a frame of a session that lost none is the bytes it always was.

Kind 31 is what the exchange with a neighbouring facility has for the controller (OA-IFC-036): a handoff, a point-out or a plan that did not complete, or a difference between the two facilities, in the words of messages 767 to 778 and 820 to 824. Each stands for two minutes from when it came. The newest four are written, newest first, `subject` counting them from 0; when more than four stand, the newest three and in the fourth place how many more (message 866). Required, no next step: the text sends the controller to voice coordination. They are the last statuses of the frame, and a frame of a session with none is the bytes it always was.

Kind 32 is written only in a switch-over session (OA-MIG-504), while a sector of this scope is on the legacy system (every sector of the config on legacy, where no overlay of kind 10 says which the scope holds): subject 0, the text `ON LEGACY - DO NOT WORK: ` (message 926) and the sectors' names, or their number where the names do not fit, required, no next step. It is ranked first, after the word of a training session.

**What a display must show of a switch-over.** A frame with an overlay of kind 20 is of a switch-over session, and each sector it draws is worked by the legacy system or by this one, as `state` of its record of kind 17 says. The display MUST draw the status of kind 32; MUST mark, in words a controller reads at the target, every target whose `owner` is a sector with `state` 1, so that nobody works it from this system (the reference display writes `LEGACY`); and, for a sector it draws as its own (kind 9, or every sector of kind 17 where no kind 10 is) whose `state` is neither 1 nor 2 or that has no record of kind 17, MUST say that the source is not stated and that the sector is not to be worked, and MUST NOT take it for either system (the reference display writes `SOURCE NOT STATED - DO NOT WORK: <names>`, and `NO SOURCE` at its targets). A frame with no overlay of kind 20 is of a session with one source, and a display says nothing of sources.

### 3.5 List row (section 5), 32 bytes plus text

| Off | Size | Field | Meaning |
|---|---|---|---|
| 0 | 1 | list | 1 holds, 2 sectors, 3 sign-in, 4 special use areas, 5 point-outs, 6 quarantined flights, 7 coast list |
| 1 | 1 | state | the row's state, by list |
| 2 | 8 | ident | by list, zero padded |
| 10 | 8 | other | by list |
| 18 | 8 | time_ns | i64; 0 when none |
| 26 | 4 | number | i32, by list |
| 30 | 2 | msg | message number; 0 when none |
| 32 | text | text | the row's text |

Per list: point-outs, `ident` is the from unit, `other` the to unit, `number` the aircraft
address. Sign-in, `ident` is the holder of the position, `number` the unit (1 or 2). Special use
areas, `ident` is the area id, `state` the area status, `time_ns` the end of a hold, text the
id and status word. Holds and sectors, `number` is the row index (the sector heading is state 0),
and the text is the engine's line. Quarantined, list 6: one row for each of the three inputs (`FLTDATA`, `SURVEIL`, `ADAPT` in
`ident`) that holds items for manual handling, state 1, `other` the reason bits of the oldest
waiting item as a u64, `time_ns` the time of the update that refused it and `number` how many items wait. Only the
oldest waiting item of each input is readable. Coast list, list 7: one row for each aircraft on
the scope's coast list, `ident` its callsign, `number` its address, `time_ns` its age in
nanoseconds from whole seconds (-1 when the age is not known), state 1 or 2 when its callsign is
in conflict; and a row with state 3 and `number` the count of aircraft the list had no room for.
When the profile draws no scope there is no coast list, and the frame holds one row, list 7, state
0xFF (not provided).

### 3.6 Entry result (section 6), 13 bytes plus text

| Off | Size | Field | Meaning |
|---|---|---|---|
| 0 | 8 | entry_seq | the entry's sequence number, within its channel. On channel 1 it is the `display_seq` of the entry request this result answers (`ENTRY_REQUEST.md`), so a display matches its request to its result |
| 8 | 1 | channel | 0 scope entry, 1 entry request from a display (the operator console is one): the two number their entries separately |
| 9 | 1 | state | 0 recording, 1 accepted, 2 refused, 3 expired, 4 undone, 5 recording late, 6 not recorded |
| 10 | 1 | next_step | 0 none, 1 report to the technician |
| 11 | 2 | msg | message number of the text; 0 when none |
| 13 | text | text | the console text |

An `entry_seq` of 0 on channel 1 is a line of the console that answers no request.

The frames of the first 10 s of an engine that went on from another also carry the results of that engine's requests of its last 20 s, each in every one of those frames that has room for it (OA-REG-139). The digest of those frames covers them.

A result of a scope entry is sent in the frame in which its state changes and is not repeated: recording,
accepted, refused or expired. A result on channel 1 is sent in that frame and in each one of the next 10 s,
until there is a newer result for the same number, so a display that was not given a frame has the results
of it from the next one it takes. It is sent as recording when the entry waits for its record, then as
accepted, recording late or not recorded when the record is decided; or as accepted or refused at once.
The results sent before come first, the oldest first, then those new in the frame. A frame has room for 64:
the new ones have it first, then the newest of the others. A result with number 0 is sent once.

### 3.7 Route (section 7, optional), 41 bytes plus 16 for each point

| Off | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | key | address of the flight, 0 when it has none |
| 4 | 16 | gufi | the flight |
| 20 | 1 | eta_state | 0 not provided, 1 estimate stated, 2 estimate degraded |
| 21 | 8 | eta_ns | i64; the estimate at the fix; 0 when eta_state is 0 |
| 29 | 8 | eta_fix | the fix of the estimate, zero padded |
| 37 | 2 | total_points | points in the route as the engine holds it |
| 39 | 2 | point_count | points sent after the record's fields; at most total_points |

then point_count points of 16 bytes: lat_e7 (i32), lon_e7 (i32), ident (8 bytes, zero padded),
the route as it is drawn. A route cut to the frame's room says so by point_count under
total_points; a decoder refuses point_count over total_points.

### 3.8 Scope columns (minor 1, in section 1)

A track record of minor 1 has, after its 54 bytes, 65 bytes of the columns the scope draws a target
from, then `trail_len` trail positions of 8 bytes each (latitude then longitude, 1e-7 degree,
newest first, at most 16). A frame of minor 0, or a record without them, has none and a display
draws no scope target for it. The 65 bytes: `alt_ft` i32 (`i32::MIN` none), `ident_age_s` u32,
`r95_m` f32 bits u32, `callsign` 8, `track_ddeg` u16, `gs_dkt` u16, `reacq_age_s` u16, `ident` u16,
`flags` u16 (the scope's target flags), `vrate_fpm` i16, `ident_state` u8, `meas_age_s` u16,
`trail_len` u8, `detail` u8 (0 full, 1 altitude only, 2 symbol only), `ground` u8 (0 not reported,
1 airborne, 2 on ground, 3 unknown), `claims` u8 (bit 0 address, 1 callsign, 2 callsign changed, 3 position doubt, 4 block suspended, 5 increased separation required: inside a 3 NM area and not eligible for 3 NM, the tag `ISR`),
`held` u8 (bit 0 callsign, 1 assigned altitude, 2 interim altitude, 3 owner, 4 plan in doubt),
`flight_callsign` 8, `assigned_ft` i32, `interim_ft` i32, `owner` 8, `ring` u8 (bit 0: 3 NM separation applies
to the aircraft, inside a 3 NM area and eligible, so a ring may be drawn at it). A trail longer than 16 is
refused. The `claims` byte carries the position doubt too (bit 3); a display reads that doubt from bit 19 of
the track's doubt word, and the suspended block (bit 4) from bit 20.

### 3.9 Alert tail (minor 1)

After its text an alert record of minor 1 has 3 bytes: `doubt` (1 when the pair or marker is in
doubt), `tie` (1 when the alert ties with the one before it in the engine's order, so that a display
may put the pairs it cannot draw first within the tie) and `state` (the mark the alert gives its
aircraft: 0 none, 1 caution, 2 warning, 3 protection lost; on the emergency net, the sources that state it:
bit 0 the transponder's Mode 3/A code, bit 1 the ADS-B emergency status, bit 2 a controller's mark, 3.14). An alert of a mark whose aircraft is on no track has `key_a` 0x80000000 plus the emergency's number and `mark_a` 0.

### 3.10 Inhibit areas (section 8, optional, minor 1)

One record for each area in force: `net` u8, `start_ns` i64, `end_ns` i64, `vertex_count` u8 (at
most 32), the vertices (8 bytes each, as a trail position), then the label as text.

### 3.11 Picture facts (section 9, optional, minor 1)

None or one record of 28 bytes: `newest_track_ns` i64 (`i64::MIN` none), `frozen_limit_ns` i64,
`flags` u32 (bit 0 the raw picture is drawn, 1 the surveillance picture is drawn, 2 first reports
are drawn, 3 the scope is drawn, 4 the terrain net runs, with or without open alerts), `terrain_refused_caution` u32, `terrain_refused_warning` u32.

When bit 0 is set (tracking has failed), the tracks are the bare raw positions: each has scope columns
with no flag and the symbol-only detail, and the two statuses of kind 10 (subject 0 the notice, subject 1
the age of the newest report and how many positions are not shown) stand at the top of the map.

### 3.12 Overlays (section 10, optional, minor 1)

One record for each mark, outline or notice the picture draws that no other section carries. A record
is `kind` u8, `state` u8, `a`, `b`, `c`, `d` i32, `e` u32, `id` 8 bytes, `other` 8 bytes, `point_count` u16, then
`point_count` vertices of 8 bytes (latitude then longitude, 1e-7 degree; at most 4,096), then a text. What the
fields mean depends on `kind`; one the kind does not use is 0. The engine states what is there; where it stands
on a display and whether it fits are the display's.

| Kind | What | Fields |
|---|---|---|
| 1 | one ring of an active special use area | `e` the ring's number; the vertices are the ring's |
| 2 | one GPS interference area | `state` its kind (0 disagreement, 1 integrity), `e` the most aircraft inside one window; four vertices, the corners of its cell, south-west first |
| 3 | one wake cue | `a`, `b` the trailing aircraft's latitude and longitude, `c`, `d` the point ahead of it at the required distance; `state` bits 0 to 6 the cue's state (0 normal, 1 caution, 2 alert), bit 7 set when the alert is from the predicted gap alone; `e` the gap in tenths of a nautical mile in its low 16 bits and the required gap in its high 16 bits |
| 4 | one converging runway ghost | `a`, `b` latitude and longitude, `e` the aircraft's address |
| 5 | one final monitor marker | `a`, `b` latitude and longitude (both i32 minimum when the position is not known), `e` the aircraft's address, `state` its severity as the engine numbers it |
| 6 | the final monitor's state, present only when one is configured | `state` 1 when it is degraded; `a`, `b`, `c` the aircraft it did not evaluate because their prediction is stale, their uncertainty too high, or the segment held too many |
| 7 | the ownership line of the flight the controller follows, none or one | `state` 0 for a flight held, 1 for one no longer held; `id` the callsign, `other` the owner unit; `a` how the owner reads (0 stated, 1 in doubt with the unit, 2 in doubt with none, 3 not stated); `b` how the hand-off reads (0 in doubt, 1 none pending, 2 offered, 3 accepted, 4 offer refused as stale); the text the unit a hand-off names |
| 8 | one piece of the strip's track-loss row | `state` which: 1 an aircraft with a level bust alert, 2 an aircraft with a route alert raised, 3 an aircraft whose route alert ended on a route change, 4 the flights the route check put off (`a` their number), 5 the holds notice, 6 the flights without a code, 7 the converging runway status, 8 the wake cue status, 9 the alert controls in force (drawn at the right of the mode row); the text its words. The names are one record each, in the order the engine ranks them |
| 9 | one sector the position of this scope holds | `id` the unit |
| 10 | the sectors the position holds are known (the position may hold none): the picture then counts as owned by those sectors and not by the display's own unit | none |
| 11 | the ownership status line of a picture finished with one, drawn with the base of the picture | as kind 7, with `a` 0 and `b` 1 to 4 |
| 12 | one coast track of a flight not in surveillance (JO 7110.65 5-13-8), at most 16 | `a`, `b` latitude and longitude of the estimated position along the flight's route, `c` the seconds since the report it starts from, `d` the speed in knots, `id` the callsign, `state` 1 when the route ended before the distance the speed gives (the point is the route's last); the text the basis, `FLAT ROUTE ESTIMATE`. The position is an estimate: no safety net reads it |
| 13 | the weather layer's header (OA-WX-016), at most one; none when the engine has no weather source | `state` the mode in its high four bits (1 en route, 2 terminal) and in its low four whether the layer holds weather (0 none to show: none received, or, with an age in `a`, a file held that this view cannot be drawn from, 1 current, 2 stale: the layer then has no cells; 1 with an age not from 0 to `b` is read as stale), with 4 added when the last file offered was refused or the input has a fault and 8 when the window lies wholly outside the product's grid (no cells), `a` the age of the data in whole seconds (i32 minimum with none received), `b` the stale limit in seconds, `c` the rectangles left out for want of room in the frame (this engine leaves none out and gives 0), `d` the block size of the rectangles in source points (0 with no cells), `e` the valid time of the data in seconds since the Unix epoch (0 with none), `id` the product (`MRMSCREF`), `other` the source (`NOAA`); no vertices; the text the layer's words, which a display draws as they are (messages 753 to 756, 758, 779 to 782 and 784 to 786) |
| 14 | one weather rectangle, at most 8,192 | `state` its level 1 to 6 (terminal numbering; an en route layer uses 2, 4 and 6), or 7 for no coverage (a gap in the data that holds a square of 5 by 5 source points is always in one or under a level; a strip up to 4 points wide, 2.4 NM, or a round gap of up to 32 points, 6 across, 3.6 NM, may be in none), `a`, `b` the latitude and longitude of its south-west corner, `c`, `d` those of its north-east corner, 1e-7 degree, south below north and west west of east; no vertices. A display draws it as the filled rectangle of its corners on the lowest layer of the map, level 7 as its outline with a pattern inside where its edges may be out of sight |
| 15 | the area the weather rectangles speak for: one, after the header and before any rectangle, of a layer that is current and not outside the grid, and none otherwise | `state` 0, `a`, `b` the latitude and longitude of its south-west corner, `c`, `d` those of its north-east corner, 1e-7 degree. What a view shows past it has no weather data: a display marks it as no coverage and never leaves it blank, which would read as clear air. Within it, map with no rectangle is air the product saw, but for the gaps kind 14 names |
| 16 | one position of the sector config, one record each in the config's order; only with a sector config | `a` its number from 1, as an entry names it, `id` its name |
| 17 | one sector of the sector config, one record each in the config's order; only with a sector config | `a` its number from 1, as an entry names it, `id` its name, `other` the name of the position that holds it at this frame, all zero when none does, `state` 1 legacy or 2 this system as its source in a switch-over, else 0 |
| 18 | the meter times as a whole, one record before those of kind 19; none until a row of the metering publication was heard (OA-REG-161) | `a` the flights and meter fixes with a scheduled time, `b` those of them this frame does not list (it lists 2,048), `c`, `d`, `e` the rows of the publication that named no flight of the session, named two or more, or contradicted the one they named, `id` the age in whole seconds of the newest row of the publication heard, an i64 with its low byte first. A display must show this age: a publication that has gone silent is told by nothing else until the times go stale |
| 19 | one flight at one meter fix with a scheduled time, in the order of the fix and then of that time | `id` the callsign, `e` the aircraft's address (0 none), `other` the meter fix, the text the route's scheduling fix (empty when not heard), at which both times are; `a` the scheduled time of arrival (STA) in seconds since the Unix epoch; `b` it less the estimated time (ETA) in seconds, above zero time to absorb and below zero time to make up, i32 minimum with no estimate; `c` and `d` the ages in seconds of the scheduled time and of the estimate (`d` -1 with none); `state` bits 0 and 1 the publication's freeze word (0 not stated, 1 not frozen, so the time is a plan that still moves, 2 frozen), bits 2 and 3 whether the scheduling fix is the meter fix (0 not heard, 1 yes, 2 no), bit 4 set when the centre's metering publication has been silent longer than the engine's limit (the ages of the times say nothing of this: a standing time is often not said again for hours) |
| 20 | the session is a switch-over, one record before those of kind 16; none in a session that is not | none |

The log, alert-end and point-out lines of the strip, the count of tracks held at 5 NM (ISR) and the
capacity notices are statuses (section 4), not overlays. A profile that draws no scope has no overlays.

### 3.13 Aural events (section 11, optional, minor 2)

One record for each sound the engine says is due in this frame, and one for each sound it says stops in this
frame (row w2-69, `docs/design/AURAL_ALERTS.md`). The engine decides; the display plays. A frame with no
event has no section 11 and states minor 1, so a frame without events is the same bytes as before; a frame
with one states minor 2 and has eleven sections. A reader of minor 1 skips the section (its flags are 0). A
display keeps no state: the sounds due are the records whose phase is not stop.

A record is 33 bytes, then any bytes a later minor adds:

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 1 | kind | 1 conflict alert, 2 terrain, 3 Mode C intruder, 4 emergency code (net 10, grade 0). A reader takes a kind above 0 it does not know and plays nothing for it; 0 is refused |
| 1 | 1 | net | the alert's net (3.3) |
| 2 | 4 | key_a | the alert's keys, as the alert record has them (the lower address of a pair, the aircraft of a terrain alert) |
| 6 | 4 | key_b | |
| 10 | 4 | key_c | |
| 14 | 8 | alert_start_ns | the alert's start (i64): net, the three keys and this are the alert's identity |
| 22 | 1 | grade | the alert's grade, 0 to 3, as the alert record states it |
| 23 | 1 | phase | 0 start, 1 continuing, 2 stop, 3 raised (the grade rose) |
| 24 | 1 | stop_reason | 0 for a phase other than stop; for a stop 1 the controller acknowledged the alert, 2 the alert closed, 3 the pair is diverging |
| 25 | 8 | start_ns | the engine time of the frame the sound started in (i64); for a stop, the time the stopped sound started |

A frame is refused for a kind of 0, a grade above 3, a phase above 3, a stop reason above 3, or a stop reason
of 0 on a stop or other than 0 on a phase that is not a stop. The sounds due come in the order of the alerts
and the stops after them in the order of the identities. A stop is written once. There are at most as many sounds due as alerts in the
frame, and as many stops as sounds due in the frame before.

### 3.14 Marked emergencies (section 13, optional, minor 3)

One record for each emergency a controller has marked and not ended, in the order of their numbers
(OA-CA-094 to 100). A frame with none has no section 13, so a session in which nothing is marked writes the
bytes it always did. More than 32 records are refused. The alert of each is in section 3 on net 10, so a display that skips this section still
shows the emergency; this section adds what a controller was told.

| Size | Field | Meaning |
|---|---|---|
| 4 | id | the emergency's number, from 1, never given again; 0 is refused |
| 1 | flags | bit 0 of a flight, bit 1 on a track the tracker holds, bit 2 the position is stated, bit 3 the selected aircraft, bit 4 the label changed or was dropped and is not checked, bit 5 handed to another facility and not yet passed by voice, bit 6 the frame shows no surveillance (withheld or raw), so the track is not shown, bit 7 with `found_ns`: that is the first track the mark has had, not one found again; without it and with no track: the mark waits, five minutes at the most, for a report of the track `key` that says what the aircraft is called, and goes on it when that is the callsign its own had said, or that of its flight where it had said none |
| 4 | key | the track's key; on no track, the one held track it may be, for a controller to move the mark to, else 0 |
| 4 | alert_key | `key_a` of its net 10 alert |
| 16 | gufi | the flight tied to the aircraft, all zero when none |
| 8 | callsign | zero padded; zeros when none is known |
| 8 | marked_by | the position that stated it |
| 8 | marked_ns | when (i64) |
| 4, 4, 8 | lat_e7, lon_e7, position_ns | the last position and its time; i64 minimum when none; a point outside the globe is refused |
| 4 | alt_ft | the altitude there, feet (i32) |
| 8 | was | with flag bit 4, the callsign before the change; else zeros |
| 8 | found_ns | when a mark with no track went on one by itself, until checked; else i64 minimum |
| 1 | possible | with no track, the live tracks with its address or flight, none of which could be taken for it |
| 8 | to | with flag bit 5, the facility a flight of the mark is handed to; else zeros |
| 8 | pass | with flag bit 5, the callsign of that flight, the one to pass, whatever `callsign` now says; else zeros |
| 1 | more_passes | how many more flights of the mark are still to be passed |
| 1 | plans | with no flight, how many flight plans have the name entered, none said to be it; else 0 |
| 8, 8, text | aircraft type: at_ns, by, text | as stated, else the flight's (`by` zeros, `at_ns` i64 minimum) |
| 8, 8, text | nature: at_ns, by, text | the nature as stated; empty text is not obtained |
| 8, 8, text | pilot's desires | the same |
| 4, 8, 8 | fuel: value, at_ns, by | minutes of fuel as stated at `at_ns`, not counted down; 0xFFFFFFFF is not obtained; above 1440 is refused |
| 4, 8, 8 | persons: value, at_ns, by | persons on board; 0xFFFFFFFF is not obtained; above 999 is refused |

A display shows NOT OBTAINED for what is not stated.

## 4. Message numbers

Each text of an alert, status, list row or entry result carries the number of a message in
`docs/operations/messages.toml` only by exact identity. The text equals the message's text, or
fits its template. A row of the table that has a `template` is matched by it, otherwise by its
text. In a template each `{name}` stands for one or more characters of the text and `{name?}` for
none or more; the words between are found in order, the first at the very start and the last at
the very end. A template of fewer than four characters of its own words fits nothing. A text that
fits two messages of different numbers carries 0. A text that only starts with a message, or only
contains one, carries 0. A display shows the text and treats 0 as "no number"; it does not invent
one. The words of a message are the table's; a template only marks where the engine puts a
variable part (an age, a feed name, a count, an aircraft).

Texts that still carry 0 are those with no row: the terrain row whose state word is `LOST` (its
word ends other lines, so no template can be told apart from them), the final monitor and special
use airspace alert texts, and the engine's own list lines (holds, sectors, special use areas).

## 5. Versioning and what a display does with an unknown section

- A frame whose major version is not 1 is refused whole with "interface version not supported".
  This is checked before anything else but the magic and the length of the header.
- A higher minor version is read. Records may have more bytes at the end; skip them.
- A section whose tag a display does not know: if its flags bit 0 is set, the frame is refused
  with "interface version not supported"; if not, the display skips the section by its length.
- A frame is refused, with the reason named, for: too short (shorter than a header), bad magic,
  length not equal to frame_len, digest mismatch, section count not equal to the header's,
  truncated section header, section running past the frame, sections out of order or repeated,
  a count that cannot fit its body, a record running past its section, a record shorter than its
  fields, trailing bytes in a section, bad text, or a value outside its range (key_kind above 1,
  altitude_kind above 1, grade above 3, a route's point_count over its total_points).
- A refused frame is never drawn. A refused frame is not a new frame (section 8), and a display that has taken no valid frame, or none
  for the silence limit, says so as section 8 states.

## 6. Test vectors

`docs/interface/vectors/` holds each vector as a `.hex` file of 32 bytes per line, and a
`.digest` file of the expected digest.

| Vector | What it checks |
|---|---|
| `empty` | the ten sections with no records |
| `one_track_one_flight` | a track, a flight and a route with two points |
| `alerts_status_lists_entries` | one record in each of the other sections, with texts |
| `unknown_optional_section` | a section with an unknown tag and flags 0: skip it |
| `unknown_required_section` | an unknown tag with bit 0 set: refuse as version not supported |
| `aural_events` | minor 2, eleven sections, and five events: a conflict alert starting, a terrain warning raised, a Mode C intruder continuing, and two stops (acknowledged, diverging) |
| `silence.txt` | not a frame: arrivals and clock readings, and the state of the silence rule (section 8) after each |

## 7. Not yet provided

These are marked in the frame as not provided; none is sent as a default.

- `source_mix` of a track: 0xFF. The tracker keeps no per-track set of sources.
- Velocity, vertical rate and radius of a first report: i32 minimum, and 0xFFFFFFFF.
- Vertical rate of a track with no altitude: i32 minimum.
- East and north velocity of a track that has had no velocity report and has fewer than four position
  reports spanning ten seconds (OA-TRK-453): i32 minimum.
- Doubt bits 0 to 14 when the profile draws no scope: bit 31.
- The coast list when the profile draws no scope: one row, state 0xFF.
- Quarantined items after the oldest of each input: not readable from the engine, not sent; the
  `number` of the row says how many wait.
- An estimate the engine does not hold: eta_state 0.
- A start the engine does not keep is the first update that published the alert (section 3.3).
- From the backup's adapter (kind 23): the vertical rate, source, radius, callsign and beacon code of a track, and the grade (0) and margin of a conflict alert; every list is one row of state 0xFF, and no flight, route or entry is sent.
  The quarantine reason bits of `other` are the engine's own reason bits of the item.

## 8. When no frame arrives

The engine states a frozen picture (kind 1) in a frame, and a frame needs the engine to publish it. When the engine stops (a
step that hangs, a killed process, a dead link or bridge) no frame comes and so no status comes, and a display that goes on
drawing the last frame shows the controller an old picture that looks live. The display must notice the silence itself, by
its own clock, and say so. Each rule below is one the display keeps; none depends on the engine.

**The clock.** The display notes the time each new frame arrives by its own monotonic clock, in nanoseconds from any origin
that does not go back. It reads neither `engine_time_ns` nor the wall clock for this: the first is the engine's, which has
stopped, and the second can be stepped.

**A new frame** is one that decoded and whose `sequence` differs from the sequence of the newest frame taken. A frame with the
same sequence is a repeat, and a frame that arrives but cannot be decoded (section 5) is refused: neither is new, neither
clears a silence, and a repeat plays no sound. A display that connects may be given the engine's newest frame with the time since it was made
(`STREAM.md`, section 2). Such a frame is not new either when it was made before the newest frame taken was, whatever its `sequence`: when that
time is more than the age of the picture shown. A lower sequence is new, because an engine that is started anew, without the
log of the one before, numbers its frames from 1.

**The limit** is the `frozen_limit_ns` of the picture facts (3.11) of the newest new frame when it is more than 0 and under 5 s,
and 5 s otherwise (a frame with no picture facts, a limit that is not positive, or a limit of 5 s or more). A frame can make
the limit tighter and never looser, because `frozen_limit_ns` is about track updates and a facility may set it above 5 s for
slow sensors, while the engine publishes a frame every second whatever the sensors do, so a long or corrupt value must not
switch the rule off. A display that has stopped hearing therefore says so 5 s after its last new frame at the latest.

**Silent** is the state from the instant the age of the newest new frame (the clock's reading less its arrival, and
what it was late by when it was given with the time since it was made) reaches the
limit, and live is the state one nanosecond before. With no frame taken at all there is no picture to mistake for a live one,
and the display says so in its own words (message 741).

**What the display states.** Within 250 ms of the state turning silent (the response limit of the report), the screen states
that the picture is not being updated, the age of the last frame, and what the controller does:

> `PICTURE NOT UPDATING - NO FRAME FOR 7.9 S - REPORT TO TECHNICIAN` (message 740; the age in seconds to a tenth, rounded down)

It stands in a place and form no other layer can cover: drawn after and above every other layer (the banner, the alert
markers, the lists and the controller's own tools), opaque, in the alert colour, at no smaller size than the banner's
(FAA-HF-STD-010A 5.6.3.2), not left out for want of room and not dismissed by the controller. It ends with the first new
frame, at once and within the same 250 ms, and the age then starts again.

**While it stands.** The display keeps the last picture on the screen, because the last known positions are still useful, and it
does not blank it. It does not move, extrapolate or re-age anything as if it were live: positions, vectors, trails, data
ages and countdowns are those of the last frame, as they were drawn, and nothing counts on by the display's own clock. It
starts no sound from a frame that is no longer current, and none from a repeat. It may stop a sound the last frame started.

**An entry made during silence.** The engine answers an entry in the entry results of the next frame, on the channel and with
the `display_seq` the request carried (3.6, `ENTRY_REQUEST.md`), and does not repeat an answer. So while no frame comes, no answer
can come, and a display that showed the entry as recording or accepted would show a state nobody has given. The display
shows an entry made while the notice stands, or before any frame, as not confirmed (message 742), in the notice, and never
as recording, accepted or refused. It may send the request, because the link may be up and the engine slow, and it does not
send it again by itself: the entry is audited, and a second send is a second entry. If the engine takes the entry, its
answer comes in the first frame that follows, matched by `display_seq`, and the display shows that state then; the text
tells the controller to check it.

**When the connection breaks.** A display that loses the engine connects again by itself and keeps trying (`STREAM.md`, section 4,
for the local stream). The watch runs on across the break: it is about frames, and neither the break nor a new connection is one.
- Until the limit, the display shows the last picture as it was drawn, and nothing in it moves or ages. That picture is no older than
  the limit, as when a frame is late. A display need not say more, since a switch from one engine to another ends within the limit.
- From the limit on, the notice stands. Its age counts from the arrival of the last new frame and not from the break. A newest frame that is
  already past the limit when it is given, as from an engine whose step hangs, is drawn with the notice standing and its age stated.
- The first frame of the next engine is new, and ends the notice if one stands. An engine that goes on from the log of the one before
  gives it a higher `sequence` than any shown; one started without that log may give the number the display has, which is a repeat, and
  the frame after it is new.
- That frame is the whole picture, as every frame is. The display draws it whole and keeps no track, alert, status or list row of the
  engine before. What it may keep is its own: the controller's settings, and where it last put an aircraft's data block.
- An entry made while no engine is connected is not sent and is not held for the next engine, and the display says so at once: the
  controller decides again on a picture that is live. An entry sent just before the break may have no answer, and the display shows
  no result it was not given.

**An engine that goes on.** An engine that goes on from the log of the one before numbers its first frame 2^20 or more past the
last one shown, and its frames of the first 10 s of engine time carry what the old engine's requests came to (3.6). A result may
so come again under a number that had one, and the newest wins. An entry of the display's own, made before that first frame,
with no result in any frame of those 10 s was never taken. The display says so (message 902, `NOT MADE - THE NEW ENGINE DID NOT
TAKE IT - ENTER IT AGAIN IF STILL WANTED`), until the controller clears it, and does not send it again. A request that only
reads, and a selection that left no record, get no result from the new engine, so one the old engine never answered is said to
be not made too. A display that missed a frame in those 10 s does not say not made of the entries then open: it shows them as
not confirmed. The first frame at or after 10 s from the new engine's first is the one that ends the wait. The rule as a
function is `oa_display_interface::switch_take`.

**The kit.** `CONFORMANCE_KIT.md` has the display state what it shows at clock readings the kit chooses, and checks the
rules above (`silence_stated`, `silence_quiet`, `silence_entries`). The rule as a function is `oa_display_interface::silence_of`,
`silence_take`, `silence_take_late` (a frame given with the time since it was made) and `silence_words`, which read no clock; `vectors/silence.txt` holds the sequences of arrivals and clock readings
with the states they must give, for a display that writes the rule itself.
