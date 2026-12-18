# Display interface (row w2-73)

OpenATCA is the engine: tracking, the safety nets, flight data, the compute and the record. A
facility, a vendor or a research group builds its own controller display on top of it. This
document is the design of the seam between the two, and of the check a display builder runs to
show their display presents what the engine says it must.

Decided with Connor on 13 Dec: the engine is ours, the display is each user's, and the reference
display and the web demo use only the published interface.

## What is there today

There is no seam. The session draws its own picture in the same process and the same thread:
`Surveillance` owns the scope (`Replay`), and `render_scope_frame` reads conflict alert, terrain
warning and feed state straight from the engine's own tables while it draws. What leaves the
session is pixels and the `Debug` text of `RegionalFrame`, which carries engine types from
several crates and has no version.

Several things a controller relies on are decided in the renderer, not in the engine:

- the conflict alert list order and its eight-row cap (session `render_ca_list_with`, repeated in
  the demo);
- the grade words on a data block (`CA_TAGS` in oa-display, held equal to `oa_ca` by tests only);
- which banner lines are shown, in what order, and which are dropped for room;
- which aircraft an alert marks, and with what grade;
- whether the picture is frozen (`data_age_alert` against the frozen limit).

Message numbers (MSG-nnn) live only in docs/operations/messages.toml. A display receives English
text, so the text is the only key it has.

The subsystem pictures (Mode C intruder, converging runways, wake cue, holds, sectors, sign-in,
special use airspace, point-outs, raw fallback) reach the frame as overlays (section 10), strip
statuses and, for the raw picture, bare tracks; the reference display reads them there and nowhere
else (OA-DIF-007).

Aural alerts reach the frame as aural events (section 11, minor 2): the engine decides what sounds and when it
stops, from the alert state it already has, and the display plays what the frame states. The written list of
the alerts that sound, with sources, is `docs/design/AURAL_ALERTS.md`; the sound's design, volume and playback
belong to the buyer (OA-DIF-032).

## The rule

The engine decides; the display draws. Anything whose wrong rendering could hide or misstate a
safety fact is decided in the engine and published as data: what is alerted, against which
aircraft, at what grade, in what order, which statuses stand, which text goes with them and what
the controller must do next. A display may choose layout, colour, fonts, symbols and interaction
style. It may not reorder, merge, drop or soften what the engine publishes as required.

## Shape

One message per engine update, the presentation frame, plus a small set of entry messages in
the other direction. Both are a versioned binary format we write ourselves (no outside
serialisation code), described byte by byte in docs/interface/, with golden vectors in the repo.
Little-endian, length-prefixed sections with a section tag, so a display can skip a section it
does not know and a newer engine can add one without breaking an older display. A section marked
required that a display does not know means the display must show "INTERFACE VERSION NOT
SUPPORTED" and refuse to present the frame as current.

### Presentation frame

Header: magic, interface major and minor version, engine build id, adaptation digest, update
sequence, engine time, frame digest (SHA-256 of the encoded frame without the digest field).

Sections, each from what the engine already holds:

1. **Tracks.** One record per displayed track: key, position, reported altitude or "not
   provided" (an assigned level is flight data, never put in the track's altitude), velocity, vertical rate, identity (address, callsign, beacon code),
   source mix, the doubt flags (coast, uncertain, code conflict, radar disagrees, RCAP, 2AC?,
   identity unconfirmed, first report), r95, measurement age.
2. **Flight data.** Joined plan per track (how joined: address, code confirmed, code
   unconfirmed), assigned and interim altitude, route points as drawn, destination, ownership
   (owner, offered to, accepted by, unknown), handoff and point-out state, estimates with date.
3. **Alerts.** Every open alert of every net (conflict alert, terrain warning, Mode C intruder,
   conflict probe, level bust, route conformance, final approach monitor, wake cue, converging
   runway ghost, special use airspace), each with: alert id stable over its life, net, grade,
   the aircraft it marks, start time, time to loss or margin, acknowledgement and suppression
   state, and its rank within its own net. The engine publishes each net's order and imposes
   none across nets: a single order would put every conflict alert ahead of a terrain warning,
   which no source supports, and ERAM and STARS keep a list per net. The reference display's
   eight-row list is a layout choice over the conflict alert order, and the count of rows not
   shown is published by the display back to the engine (see presentation report).
4. **Status.** Every standing status, ranked: net availability and degraded reasons, feed
   states, frozen picture, surveillance lost, raw fallback, log behind, recording late,
   inhibits in force (each with principal and scope), capacity notices (tracks not shown,
   figures not placed). Each carries its message number, its text and its next step.
5. **Lists.** Holds, sectors and positions, sign-in, special use airspace status, point-outs,
   quarantined flights, coast list, each as data.
6. **Entry results.** For each controller entry since the last frame: the entry sequence, its
   state (recording, accepted, refused, expired, undone, recording late, not recorded), message
   number, text and next step.

Every text the engine sends carries its MSG number, so a display may translate or restyle text
while the number stays the key, and the conformance kit can check by number.

### Entries

A display sends entries as structured requests, not keystrokes: the request kind (the existing
`ConsoleAction` and session `Action` set), its arguments, the position and principal, and a
display sequence. The engine answers in the next frame's entry results. The console grammar in
oa-display stays as the reference display's own parser of typed text; a display with flyouts and
a trackball builds the same requests. The input log, audit chain and acknowledgement rules are
unchanged: an audited entry is accepted only once its record is on disk. The request is written byte by
byte in `docs/interface/ENTRY_REQUEST.md` (OA-DIF-008 to OA-DIF-011): the session takes every entry through
one point that checks the claimed position and principal against the sign-in and the values by the grammar's
own rules, the reference console reads typed text into a request and submits it there, each request is on the
input log as its own record, and the result in the next frame carries the display sequence of the request.

### Presentation report

The display answers each frame with what it presented: the frame digest it drew, the time it
became visible, and for each required item (every alert and status the engine marks required)
whether it is on screen, and if not, why (off the visible area, list full, hidden by the
controller under a rule the engine allows). The engine logs the reports, raises a standing
DISPLAY NOT PRESENTING status after a stated number of missed frames, and counts required items
not presented. Today nothing tells the engine whether the controller can see an alert; with
several displays built by others, the engine needs to know.

The report is written byte by byte in `docs/interface/PRESENTATION_REPORT.md`. Until the engine has a written list of
what a controller may hide, nothing required is hidden: the reason exists on the wire and the engine counts it as not
presented.

This is ours: no FAA or EUROCONTROL source asks a display to report back what it showed. It is
the check that makes "each user builds their own display" safe to say.

## Conformance kit

A program and a set of recorded scenarios. The kit plays the engine side: it sends presentation
frames from the scenarios to the display under test (in process through the library, or over the
transport) and reads the presentation reports and the entries it receives. It checks:

- every required alert and status reported presented within the response limit (250 ms p95 from
  frame to visible, the w2-50 limit), and never one reported presented that was not sent;
- the published order kept wherever the display shows a list (reported row order);
- every text shown keyed by its message number;
- entries well formed, and the display showing each entry's state, including recording and
  recording late;
- an unknown required section refused with the version message;
- the aural events (row w2-69, `AURAL_ALERTS.md`): an event stated for every alert that sounds, a stop once the
  controller has acted, none for diverging traffic, and each sounding event reported shown.

(Built in step 5: the report carries the rows of the lists it shows, in minor 1; it carries neither the texts
shown nor the states of the entries, so those two checks are named not checkable in the kit's output until a
later minor version adds them.) It cannot check pixels on someone else's screen. It checks what the display says it did, and a
display that lies defeats it; the kit says so in its own output.

## Transport

The frame and the entries are bytes; how they travel is a second layer. First: in process
(the library) and a local stream (Unix socket), each with a stated bound on queue length and a
rule for a slow display (the engine never waits for a display; a display that falls behind gets
the newest frame and a count of frames skipped). A network transport for remote displays is
later and goes through the gateway design (w5-08).

## Order of work

1. **Publish without changing the picture.** The engine assembles the presentation frame from
   what it holds today, including the decisions now made in the renderer (list order, grades,
   alert marks, status ranking, frozen picture). Codec, spec and golden vectors. The reference
   display draws from the decoded frame only. Proof: every pixel and frame digest identical to
   main on the pinned scenes and the real hour, because the same decisions now come through the
   interface.
2. **Message numbers on the wire,** for every text the frame carries.
3. **Entries as structured requests,** the reference console building them from typed text.
4. **Presentation report and the DISPLAY NOT PRESENTING status** (`docs/interface/PRESENTATION_REPORT.md`,
   OA-DIF-013 to OA-DIF-018): the report is a versioned binary message, the reference display builds it from
   what it placed, the engine takes it through one entry point and logs it, and a display that reported and
   stops is named after 4 frames.
5. **The conformance kit** (`docs/interface/CONFORMANCE_KIT.md`, OA-DIF-019 to OA-DIF-022), run in CI against the
   reference display: the crate `oa-display-kit` (the trait a display implements, the checks and the program),
   scenarios recorded from the session in `docs/interface/vectors/kit/`, and the report's list rows (minor 1) that the
   order check reads. Two checks are not checkable on the report as it stands, and the kit says so: the text shown by
   message number, and the state shown for each entry.
6. **Local stream transport and the web demo** (`docs/interface/STREAM.md`, OA-DIF-023 to OA-DIF-027): the crate
   `oa-display-stream` (a Unix socket, length-prefixed messages, std only, a bounded queue for each display, a
   count of frames dropped for a slow display and a disconnect read as missed reports), the kit's trait implemented
   over it and run in CI beside the in-process run, and a page that is a display of the stream through a small local
   bridge (`tools/oa-display-demo`). The controller web demo of w6-11 is not moved: the page of step 6 shows the
   round trip and is not a workstation.

7. **The reference display and the web demo's page link no engine** (OA-DIF-028, OA-DIF-029): the state of the safety nets
   moved to `oa-net-state` (no dependency; `oa-safety` re-exports it), the scope's pure chain to `oa-scope-core`
   (`oa-scope-replay` re-exports it), the scope's construction to `oa_reference_display::setup`, and the display's own state to
   `oa_reference_display::display`, so a display is built from an adaptation as bytes. The session keeps its own scope state and
   draws with the same functions. A test fails when an engine crate becomes reachable from the display, its adapter or the bridge.

Each step lands on its own, with the reference display unchanged in what it shows.

## Not decided here

- Whether a display may hide a required item at the controller's request, and which: the
  engine needs a written list of what may be hidden (for example a suppressed conflict alert's
  ring, not its list row). Until written, nothing required may be hidden.
- Remote displays over a network and their security.
