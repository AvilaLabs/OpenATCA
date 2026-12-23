# Degraded states and how the engine publishes them (row w5-18)

The engine publishes every degraded state it can detect through the display interface (row w2-73) as
a required status of the presentation frame, in the product's own words, naming what failed. How a
buyer's display draws it is the buyer's; the reference display draws it as a line of the safety
banner, and the conformance kit's `degraded` scenario and the drills in
`tools/oa-display-kit-reference/tests/degraded.rs` hold it to that. This document is the inventory: for
each state, its public source, what the engine detects and how, what it publishes, and what is
missing. A state the engine cannot detect has no status, and says why and what comes next. Nothing
here claims the behaviour of ERAM or STARS: the sources name the situations, and the words are ours.

Requirements: OA-DIF-037 to OA-DIF-041. Decided with Connor on 13 Dec (the finish line of row w5-18).

## Sources, and what each is read for

| Source | What it is read for | What this repository holds of it |
|---|---|---|
| JO 7110.65BB para 13-1-16, "Surveillance and flight data outages" | Loss of surveillance or flight data | The order's own words: "In the event of a surveillance or flight data outage, electronic flight data may be used to support situational awareness while the facility transitions to alternate automation capabilities or non radar procedures." Only the situation is used, not a procedure. |
| JO 7110.65BB para 13-1-15, "Interfacility connectivity" | Loss of interfacility connectivity | The order's own words: "In the event of a loss of connectivity to an adjacent ERAM facility, continue use of EDST with appropriate recognition that alert data may be affected." The link to a neighbour is state 5, built in row w4-17; the words of its status say that alert data may be affected. |
| JO 3120.4S Appendix D | STARS full service level and emergency service level, as a training topic | `docs/DEMO_FIDELITY.md` STARS-01, STARS-10 and STARS-11: the order names the topic; it is not an interface specification, and the screen or the failover behaviour is not published there. |
| LS-005 (`docs/LEGACY_SHORTCOMINGS.md`) | When all three ERAM channels fail the fallback is DARC, and controllers reported they were not current on it or on EBUS | Class P: NATCA ATSAP report, Oct to Dec 2015. The product's answer is that degraded modes use the same display and commands as normal mode. |
| JO 7210.3EE para 3-6-7 | Fusion degradation and facility contingency procedures | The functional reading in `tools/oa-regional-session/README.md` (JO 7110.65BB, linked there). |

## The states

### 1. Loss of host or flight data (7110.65 13-1-16)

- **Detects.** The flight feed (`FLIGHT` in the session's feed list, place 1) is lost when its source
  reports it down (a `FEED DOWN` row, which the importer writes at the last data before a gap over 60 s),
  when it has sent nothing for 5 s, or when its transport is disconnected. It is slow after 2 s. Its first
  state, before any message, is "no message seen". The surveillance picture is not touched by it.
- **Published today (before this row).** The feed line, as a feed status (kind 8, subject 1). Nothing
  said that what was lost was flight data, so a display could not tell the loss of the flight feed
  from that of the weather feed except by reading English.
- **Published now.** Kind 22, flight data lost, subject 1, in place of that feed's kind 8 status:
  `FEED FLIGHT LOST - REPORT TO TECHNICIAN, AGE <age>` (message 68; age in seconds to a tenth, or
  `FEED FLIGHT LOST >49D - REPORT TO TECHNICIAN` and `FEED FLIGHT DISCONNECTED - REPORT TO TECHNICIAN`
  for those two states). A slow flight feed, one with no message seen and one that sent a bad message
  stay kind 8. Written only while the loss stands.
- **Missing.** The engine does not say that the plans, amendments and ownership shown are from before
  the loss, row by row; the status says it once, for the picture. The host here is the engine's own
  upstream flight feed: a failure of a facility's host computer system is not an input the engine
  has (state 5).

### 2. STARS full service and emergency service (JO 3120.4S App. D)

- **Detects.** Nothing by those names. The engine has no service level: it has the three modes of
  `RegionalOperatorMode` (surveillance, flight data only by the operator's choice, and surveillance
  lost) and the raw picture after a failed tracker. The README states that no FSL or EFSL flag
  mapping is claimed.
- **Published now.** The modes and the raw picture, by their own states (3 and 4 below).
- **Cannot be detected yet.** Why: the appendix names the service levels as a training topic and
  publishes neither what triggers a change of level nor what the screen shows
  (`docs/DEMO_FIDELITY.md` STARS-10, STARS-11), so there is nothing public to detect against, and
  inventing a trigger would claim behaviour nobody has published. Next step: none until a public
  description of the levels exists; a buyer who has one maps the engine's states (3 and 4) to its
  levels at their display, which is what the interface leaves to the display.

### 3. Loss of surveillance, and the picture that stops

- **Detects.** The track feed (place 0) is down when its source says so or when it has sent no position
  for 5 times the feed's period (1 s by default). The picture is frozen when the newest track update is
  5 s old (`DEFAULT_FROZEN_LIMIT_NS`). The sensor behind the track feed is one aggregate stream: the
  input format has no sensor identity, so the failure of one radar among several is not told from the
  failure of the feed (state 6).
- **Published today and now.**
  - Feed status, kind 8, subject 0 (message 68): `FEED TRACK LOST - REPORT TO TECHNICIAN, AGE <age>`.
  - The mode, kind 9 (message 100): `MODE FLIGHT DATA ONLY | SURVEILLANCE LOST | FUSION OFF - REPORT TO TECHNICIAN`.
  - The frozen picture, kind 1 (message 84): `PICTURE FROZEN - REPORT TO TECHNICIAN, AGE <age>`.

  The flight data and handoff state go on, and the products that need surveillance are withheld with their
  own unavailable statuses.
  When the flight feed is lost as well, the mode is
  `MODE NO SURVEILLANCE | NO FLIGHT DATA | FUSION OFF - REPORT TO TECHNICIAN` (kind 9, message 644), so the
  words never claim flight data that is gone. The feed statuses of both feeds stand beside it.
- **Missing.** Nothing for this state beyond what is above.

### 4. A failed tracker, and the fallback it steps down to (LS-005's own point)

- **Detects.** The tracker refuses every report or cannot build its output, or drops a fraction
  of reports (`regional_inject_tracker_failure` and its two siblings).
- **Published today and now.** The raw picture: `TRACKING FAILED - RAW POSITIONS ONLY` (kind 10, subject 0)
  and `NEWEST REPORT <age> S OLD` (subject 1, or `NO POSITION REPORT RECEIVED`), every net unavailable
  (kinds 4 and 5, one status for each net, `CONFLICT ALERT UNAVAILABLE: MAINTENANCE - REPORT TO
  TECHNICIAN, AGE <age>` and so on), and the picture facts say the picture is raw. It ends after tracking
  has been healthy for 10 frames in a row. The two raw notices had no message number before this row
  (messages 566 to 568 are theirs); their words are unchanged.
- **Missing.** This is the only fallback the engine has: the same display and the same commands, with the
  raw positions in place of tracks, which is the answer LS-005 asks for. The fallback of a lost host
  to another system is state 7.

### 5. Loss of interfacility connectivity (7110.65 13-1-15), and a failed network

- **Detects.** The link to each neighbouring facility (`oa-ifc`, OA-IFC-007 to OA-IFC-009). A link is lost when its
  request to open has gone unanswered three times, 5 s apart (15 s), or when the neighbour has been silent for 5 s and
  has not answered two probes, 5 s apart (15 s from the last thing it sent), inside the 60 s in which the ERAM to
  non-US interface is "designed to detect and recover from failures" (NAS-IC-82422100 3.2.2.2). It asks again every
  10 s. A link that has not yet come up and is still asking is not lost. The exchanges waiting for an answer when the
  link is lost fail in the same call with the cause `LinkLost`. The link is not wired to a transport or to the command
  line yet, and the interfacility messages are not in the input log, so a replay does not reproduce a link: the loss
  is detected in a session that is given a link (`oa_regional_session::interfacility`) and not in a recording.
- **Published now.** Each lost link is one required status of kind 29, named (OA-IFC-023, OA-DSP-197):
  `LINK <peer> LOST - ALERT DATA MAY BE AFFECTED - REPORT TO TECHNICIAN` (message 765), the words of paragraph 13-1-15
  ("continue use of EDST with appropriate recognition that alert data may be affected"). It is no line of the banner, whose
  rows a lost radar needs: the reference display says it as the last part of the track-loss row, `LINK LOST <peer>` or
  `LINKS LOST <n>: <peers>` (OA-DSP-198, OA-DSP-199). It goes when the link is up again. The flight whose exchange was
  waiting is cleared of its handoff and marked in doubt, so the ownership line reads `HANDOFF ?`, and the controller's
  notice says that the exchange was not completed because the link was lost and to coordinate by voice (message 767;
  message 768 for an exchange the neighbour did not answer on a link that stayed up, 769 for a refusal, 770 for an
  acknowledgement that states another picture). When the link is back each side states what it holds of every flight, and a
  difference is told on both sides (OA-IFC-032, messages 778, 823 and 824). The drill that cuts the link in the middle of a handoff and follows it
  to the display's report and to the status going away is `tools/oa-regional-session/tests/interfacility_drill.rs`.
- **Missing.** No transport is connected and the session does not drive the bridge yet. Receiving a flight plan from a
  neighbour is not built: one that arrives is refused, not acknowledged, and told to the controller (message 822). The notice of an exchange is
  returned to the shell by the bridge and is not a status of the presentation frame, which has no kind for it. The words say
  that alert data may be affected and not which: the engine does not mark the neighbour's flights near the boundary. The
  network the engine runs on is the buyer's; the engine sees it only through the feeds, the links and the display's reports
  (state 8). The messages themselves are ours and have met only a simulated neighbour (OA-IFC-001): a real ERAM or STARS
  link needs the definitions of row x-08.

### 6. A failed sensor

- **Detects.** The aggregate track feed (state 3). In a run with a radar table, each radar's north
  marker is counted and the radar is `Lost` after missing more than `RADAR_LOSS_SCANS` scans
  (`SensorFeed` in `radar_input.rs`); the registration monitor of the radar fusion raises `REG SUSPECT`
  and `REG NOT CONVERGING` for a radar whose registration is doubtful.
- **Published now.** The aggregate loss, as state 3. The registration notices, as feed statuses
  (kind 8, subject 5 and up, the radar named in the text). A radar lost in the radar-import run is a feed
  that is lost, named by its site (at most 8 characters, from the site table): kind 8, subject 5 and up,
  `FEED <site> LOST - REPORT TO TECHNICIAN, AGE <age>` (message 68), where the age is that of the
  radar's latest north marker. It takes the room the five feeds leave, ahead of the registration notices.
  The tracks it can no longer vouch for are still counted ISR (kind 19, not required).
- **Missing.** A radar that is degraded (refusing plots) or not yet seen has no status, only the radar
  table's line.
- **How the session knows a radar is lost.** The loss is read from the north markers (CAT034) of each
  radar, and the session notes them itself. Every radar row that reaches the session, from the recording or
  from the input log, goes through `surveillance_offer_radar`, which notes the receipt of each north marker
  of a radar in the site table (`north_marker_sensor`, the one test of a marker, which the radar import
  uses too) before the fusion counts the row as not a plot. The times are kept in `SeparationMode`, one
  slot per radar, reserved when the radar fusion is attached, so noting one never allocates. A radar is lost
  when more than `RADAR_LOSS_SCANS` of its scan periods have passed since its latest marker, by the same
  rule `feed_state` gives the recording's bookkeeping; a radar with no marker yet is not seen and has no
  status. The status is built when the frame's feed list is, from those times and the frame's own time.
  So a `--radar-fusion` session is told nothing about its radars but their rows, and a run driven only by
  the input log publishes the same loss on replay. A run with no fusion has no rows to offer; it tells the
  runtime the marker times it keeps (`regional_set_radar`), which the runtime takes only when it has no
  fusion, so there is one table and one rule and the two entrances cannot disagree.
- **Drilled.** `tools/oa-display-kit-reference/tests/degraded.rs` stops one radar's markers, checks the
  status with its site name and age, that the track feed is not reported lost, that a merely degraded radar
  is not, and that it clears when the markers return; the kit's `degraded` scenario holds the same states
  (frames 7 to 9) recorded with a site table.

### 7. The lost-host fallback of LS-005

- **Detects.** The adapter does not decide that the main engine is lost: the selector is a later increment
  of row w5-01 (`docs/design/DISSIMILAR_THREAD.md`). It publishes while the backup is the source of the
  picture, and the selector will be what starts it. The backup's own stream says when it is not producing
  (`Z`, a block that does not agree, the heartbeat), and the adapter refuses a stream that is not `DIS2`.
- **Published.** A small adapter, `tools/oa-dis-adapter` (a crate of its own, outside `dissimilar/`), reads only the
  backup's documented stream (`dissimilar/FORMAT.md`) and writes frames from its tracks and conflict alert
  pairs, serving them on the local stream (`oa-dis-adapter --socket PATH [FILE]`). Kind 23, written
  only by the adapter, says whose picture it is: subject 0 `BACKUP TRACKING - MAIN SYSTEM LOST - REPORT TO
  TECHNICIAN` (message 645), subject 1 `BACKUP PROVIDES TRACKS AND CONFLICT ALERT ONLY` (646), subject 2
  `BACKUP CONFLICT ALERT INCOMPLETE - REPORT TO TECHNICIAN` (647, only in a cycle whose alert work was
  incomplete).
- **Marked not provided, never filled.** The vertical rate, source, radius, callsign and beacon code of every
  track; every flight, route, entry and list (one row of state 0xFF for each list); the grade of every alert
  (0) and its margin; the build and the adaptation of the header (all zero). The text of an alert is its two
  addresses, since the backup has no callsigns. The picture facts state the newest track update and the
  backup's own 5 s limit on an accepted report, and no scope, first report or terrain bit.
- **Drilled.** `tools/oa-dis-adapter/tests/drill.rs`: the session on its synthetic load runs ten updates and
  is stopped (the kill); the backup's stream for the aircraft it held is read by the adapter, the first frame
  carrying the next update number; the same reference display presents each frame with every required item
  presented, including the kind 23 status and the alert; the kit is then run against the display on those
  frames and no check fails. The checks the kit cannot do on any display are as for the reference display
  (message keys, entries). With `OA_DIS_DRILL_STREAM` the same test reads the stream the real takeover drill
  wrote (`dis-drill --scenario kill`, 10 Dec 2026 hour, session killed at its 600th update): 120 frames from
  the killed second were presented, about 980 tracks each, from a clip that stays outside the repository.
- **What the kit does not cover.** The kit's recorded scenarios have none of kind 23; the kit run here
  is on frames the adapter wrote, in memory, not on a scenario that is recorded and held to. The first
  attempt of this drill failed: a frame with no picture facts is refused by the reference display
  ("the frame carries no picture facts"), and the kit's `report_form` check failed on all 8 frames until the
  adapter wrote them. That is why the adapter writes the facts.
- **Missing.** The selector that starts the adapter when the main engine is lost, and a frozen picture
  status from the backup's heartbeat (the facts carry the newest update, so a display that
  reads them can tell). Both are the selector's row.

### 8. The link to the display, and what the display does not show

- **Detects.** A display that reported and has stopped (4 missed reports in a row, which a disconnect is
  read as), and the required items its last report on time did not show.
- **Published.** Kind 20 `DISPLAY NOT PRESENTING - REPORT TO TECHNICIAN` and kind 21 `REQUIRED NOT
  PRESENTED <n> ... - REPORT TO TECHNICIAN` (OA-DIF-017, OA-DIF-025). This row changed nothing here; it
  is listed because it is the link the engine can see.

## The other feeds

The route, weather and adaptation feeds (places 2 to 4) are lost by the same rules as the flight feed and
are published as kind 8, the feed named in the text and its place in `subject`:
`FEED ROUTE LOST - REPORT TO TECHNICIAN, AGE <age>`, `FEED WEATHER ...` and `FEED ADAPT ...`. The
handbook's feed table (`docs/guide/reference/feeds.md`) lists the line of every feed state.

## Where the web demo stands

The demo's drills (OA-DEMO-016) are the feed, the tracker and conflict alert. Its engine keeps copies of the
product's texts and limits and is checked against the product's sources by its own test, so nothing
here changes it. The session drills of this row follow the same three faults through the interface, and add
the flight feed, the route, weather and adaptation feeds, and the frozen picture; the demo takes them
from the frames when a drill for them is added to its page.

## Pins moved by this row

The `statuses` scenario of the kit gains kind 22 in one of its groups, so `statuses_2.hex` and the
`statuses.scenario` manifest change; the `degraded` scenario is new, with a radar site table in its
recording. No other recorded vector, digest or pin changes: a frame with no loss of the flight feed is the
bytes it was, and the words of every status are unchanged, including the mode text of a lost track feed
(message 100) which stays true when the flight feed is up. `statuses_6.hex` (the raw picture frame)
changes because its two raw notices now carry message numbers 566 and 567. The wrong words for both feeds lost (`MODE FLIGHT DATA ONLY | SURVEILLANCE LOST` while the flight feed was also lost)
are replaced by `MODE NO SURVEILLANCE | NO FLIGHT DATA | FUSION OFF - REPORT TO TECHNICIAN` (message 644) only
when both feeds are lost, so the pinned banner text of a lost track feed alone (message 100) is unchanged. The
synthetic session fixture loses the track feed and its flight feed is silent past 5 s, so its mode text changed and
five pins in `tools/oa-regional-session/tests/step_copy_identity.rs` moved for that reason only: the default and hour
frame digests (`9d6aed8b...` to `43345711...`), the small-edge and peak frame digests (`0e230cc1...` to
`1d7bde8e...`) and the CLI session frame-line digest (`96273b2c...` to `bd2623f7...`). No pixel digest moved
and with the both-lost case taken out every old value comes back (checked). The target inventory of
`crates/oa-sealed/tests/targets.rs` is 34 with the adapter's binary, which reads through the guard.
The runtime's own noting of north markers (state 6) moves no pin:
the lost radar of a recording was already published from the host's marker times, and the same times now come from the
rows; the kit's `degraded` scenario re-records to the same bytes (its site now has a 1 s scan, so the radar is lost
three seconds after its last marker, and the loss frame still reads `AGE 5.0S`), and with the noting switched off the
new tests fail (the lost radar is never published) and every other value is the one it was. The radar session's
test now expects its radar, whose markers stop at 2 s, to be published as lost from 6 s (frames before
6 s are equal as before).

## Left

- A status for a degraded radar (state 6).
- States 2 and 5: no detector exists, for the reasons given. State 7 has no selector.
