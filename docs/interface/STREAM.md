# The local stream (OA-DIF-023 to OA-DIF-027, OA-DIF-055, OA-DIF-057 to OA-DIF-059, OA-DIF-065)

Version 3 (2 adds the newest frame a display is given as it connects, kind 10; 3 adds what a display needs that hears two engines, kinds 11 to 14, section 7; a display that says version 1 or 2 is served as before). The engine serves presentation frames to one or more displays over a Unix socket. This is the
second layer of `docs/design/DISPLAY_INTERFACE.md`: the frame (`PRESENTATION_FRAME.md`), the request
(`ENTRY_REQUEST.md`) and the report (`PRESENTATION_REPORT.md`) are bytes and are not changed by how they travel. The
code is `crates/oa-display-stream` (std only, no dependency but the interface and the kit's trait) and the engine's
harness and the web bridge are `tools/oa-display-demo`.

## 1. Why a Unix socket

A Unix socket is local to the machine, needs no port, and is protected by the permissions of its path (the server
makes the socket readable and writable by its owner alone; there is no network address to scan or to bind by
mistake). A display on another machine is not the case this layer serves: that goes through the gateway design
(w5-08). Loopback TCP would work the same way in code but opens a port that any local program may connect to. The one
place a loopback TCP socket is used is the web bridge (section 5), because a browser can speak nothing else, and
that port serves one page and one WebSocket.

## 2. Messages

Each message is `u32` length (little endian, counting the kind byte and the payload), a kind byte and the payload. A
reader refuses a length of 0, a length over its limit (32 MiB and 21 bytes from the engine, 1 MiB from a display) and a
kind it does not know, in that order and before it reads the message; the stream is then closed.

| Kind | Name | From | Payload |
|---|---|---|---|
| 1 | Hello | display | `OADS`, stream version `u16` (3, 2 or 1), position `u32`; the first message, and the only one allowed first |
| 2 | Frame | engine | `u32` frames dropped for this display since the last it was sent, then the encoded frame |
| 3 | Request | display | an encoded entry request |
| 4 | Report | display | an encoded presentation report |
| 5 | Refused | display | the words shown for a frame refused whole (no report is made for it) |
| 6 | Drive | engine | an encoded entry request the display is to make (the kit's `enter`) |
| 7 | Clock | engine | the display's monotonic clock reads this from now on: `u64` nanoseconds (the kit's `at`) |
| 8 | Ask | engine | what does the display show of the silence rule at its clock? No payload (the kit's `silence`) |
| 9 | Silence | display | the answer to Ask: one byte 0 when the display states nothing, otherwise 1, `shown` and `picture_kept` a byte each, the age as `u64` and the count of entries not confirmed as `u32`, 15 bytes; a display that says how many entries were not made adds that count as `u32`, 19 bytes |
| 10 | Newest | engine | `u64` nanoseconds since the engine made its newest frame, then that frame, encoded |
| 11 | Standing | engine | version 3: the engine's term `u64` and whether it serves `u8` (0 or 1); first after the hello and at each change |
| 12 | Beat | display | version 3: a counter `u64`, from 1 and always rising, and the highest term the display has heard `u64`; first after the hello and every 500 ms |
| 13 | ServedFrame | engine | version 3, in place of Frame: the term `u64` and a counter `u64`, then as Frame |
| 14 | ServedNewest | engine | version 3, in place of Newest: the term `u64`, then as Newest |

**The newest frame** (kind 10) comes to a display that says version 2 or later (as kind 14 to one of version 3), before any other frame, when the engine has made one.
It is that one frame and never one before it. The age is of the engine's own monotonic clock, from when it made the frame to when it writes the
message, so the display compares no clock with the engine's. The display counts the picture's age from when the frame was made: its arrival less that
age. When it has shown that frame, or one made after it, it is no new picture: the display draws nothing, starts no sound and sends no answer
(`PRESENTATION_FRAME.md`, section 8). Otherwise it answers as to any frame. A version 1 display closes the stream at a kind it does not know,
so it is not sent this one and has the next frame, up to a second later.

Kinds 7 to 9 are the conformance kit's, for the rule of `PRESENTATION_FRAME.md` section 8: the engine side of a stream that is not the kit sends none, so an engine and a display that do not run the kit are unchanged. A Clock is queued in order with the frames, so a display reads the time before the frame it stamps.

For each frame a display sends the requests it made, oldest first, and then one closing message: the report, or the
refusal. The kit's `StreamDisplay` reads to that message, so a reply is whole.

## 3. Bounds and a slow display

| Bound | Default | Effect when over |
|---|---|---|
| frames queued for one display | 4 | the oldest queued frame is dropped and counted; the display is told on its next frame |
| largest frame | 32 MiB | the frame is not queued, is counted as oversize and as skipped; the newest frame stays the one before |
| messages from displays held for the engine | 1024 | the oldest is dropped and counted |
| write timeout | 5 s | the display is disconnected |

The engine never waits for a display. `Server::publish` takes one lock for each display for the length of a push and
returns; a thread for each display writes its queue. It makes one copy of the frame, shared by
all of them, and keeps it for a display that connects before the next; with no display connected the copy goes into the memory of the last. The
newest frame of a display that connects takes one place in its queue and is no further copy, however often it connects. A display that falls behind keeps
the newest frames, as the design says. Counts for each display (`offered`, `sent`, `dropped`, `oversize`,
`bytes_sent`, `received`, `received_dropped`) are in `Server::stats`.

The session itself does not link the stream. The harness calls `publish` with the bytes the session already wrote
(`presentation_bytes`), so the session's per-frame work is unchanged: its allocation check is the same with and without
a display.

## 4. A display that goes

A disconnect reaches the harness as a `Disconnected` message and nothing more. The engine's rule is the report rule
of `PRESENTATION_REPORT.md` section 4 unchanged: a frame sent without a good report back counts, and after 4
DISPLAY NOT PRESENTING (kind 20) stands in the frame, until the first good report. The first good report of a display that reconnects
clears the status. No state of the stream is held in the session.

**A display connects again by itself.** When the stream ends, or no engine is there yet, the display waits 100 ms, connects to the same
path and says hello, for as long as it takes. It does not stop trying and does not ask the controller. The wait keeps a dead path from
costing more than ten tries a second; it does not grow, because a switch between engines has 5 s in all. A connection to an engine that
hangs can wait without end, so it is made where it holds up neither the drawing nor the display's clock. The hello says the same
position; the display's own numbers of its entries and reports go on. The engine gives it its newest frame at once (section 2)
and nothing else of what was missed: each frame is the whole picture. What the display shows meanwhile is `PRESENTATION_FRAME.md` section 8. `serve_display` and the web bridge do this (OA-DIF-057).
The display on a real screen (`tools/oa-display-screen`, OA-DIF-058) may have one thread only, so it reads with `Polled`, which waits for
nothing but a connection to an engine that hangs with its list of waiting displays full.

An engine that is started at the path of one that died takes the path over in one step (a new socket is renamed onto it),
so a display that connects finds the dead socket, which refuses it, or the new one. An engine is refused a path where
something answers, hung or not, and one that holds a file that is no socket (OA-DIF-055).

## 5. The web demo

`oa-display-demo` (the engine's end) steps the session's synthetic dense scene (the kit's), serves the stream on a socket in a directory
of its own, and serves on 127.0.0.1 (default port 8765) one page and `/ws`. The bridge is a display of the stream for
each page: it draws each frame with the reference display (the session's scope state, as the kit's reference does),
sends the page what was placed (tracks, alerts, statuses, and the rows of each list in the order they were drawn), and
when the page says `drawn` it sends the engine the report, with the time visible taken as the frame's engine time plus
the time from its arrival at the bridge to the page's word. The page draws the tracks and the two lists, and has two
entries: NEXT, and SELECT of an aircraft clicked on the scope. Each is sent as an entry request with a number of the
display's own; the engine reads it and notes it. The demo engine does not act on entries (it has no console); it
shows that they arrive.

The page is one file with its style and script in it and loads nothing; the bridge sends a Content-Security-Policy
that allows only that, and the WebSocket to 127.0.0.1. It is a demonstration of the round trip, not a controller
workstation, and the controller web demo of w6-11 is a separate program that does not use it.

## 6. Checks

- `oa-display-stream-check` plays the kit's scenarios at the reference display in process and again through the
  stream, and fails when the verdicts differ (the line of `visible_time` is compared by its status, as it carries the
  time the run took) or a frame is dropped. CI runs it after `oa-display-kit-reference` (OA-DIF-026).
- `crates/oa-display-stream/tests/stream.rs` tests the framing, the bounds, a slow display, a display that goes, the
  latency, and the WebSocket's digests against the standards' own examples.
- `tools/oa-display-demo/tests/demo.rs` tests reports taken by the engine, the 4-frame rule after a disconnect, a slow
  display's cost to the session, a page's round trip through the bridge, and the kit's two runs.

## 7. Two engines

Two engines may serve one airspace in turn, one at a time (OA-REG-144). A display of version 3 connects to both at all times, one path
and one connection each, and takes the frames of one. A display with one path follows the same rules with one engine.

**What the engine does.** It says its **term**, a number that rises each time another engine begins to serve, and whether it serves
(`Server::set_standing`). Until told, it has term 0 and serves: an engine alone. While it does not serve it sends no frame and keeps
its displays. For each frame an engine that must ask whether it may serve does these in this order:

1. `Server::look`: takes the newest counter of each display's beats.
2. Asks its seat whether it may serve.
3. `Server::publish_served`: sends the frame, to each display with the counter taken at 1.

**The counter is taken before the question, never when the frame is written.** A counter read after the question could have been sent
after the engine lost the right to serve, and an engine held between the two for a minute would then send an old picture with a new
counter. Taken before, the counter is no newer than the answer, and a frame held anywhere after it grows old on the display's own
clock. No clock of an engine is compared with a clock of a display. An engine or display of another maker keeps the same order.

**What the display does** (`crates/oa-display-stream/src/choose.rs`):

1. It takes frames only of the highest term it has ever heard from either engine, in a Standing or with a frame. It keeps that number
   over breaks, and sends it in every beat, so an engine that lost its place learns of it from the display (`Server::highest_term`).
2. It takes no frame whose counter it sent more than 2,000 ms ago, or never sent to that engine on this connection. It keeps the last
   8 beats of each.
3. It keeps the engine it has while that one is connected, serves and has the highest term. It changes at the first frame of the other
   that passes 1 and 2.
4. When two serve in one term it keeps the one it has, sends entries to neither and states `TWO ENGINES SERVE - REPORT TO
   TECHNICIAN`, until one says that it does not serve, goes to a higher term or has been gone for 5 s.
5. Just started, with two paths, it takes no frame for 1 s or until both engines have said their standing.
6. A ServedNewest passes 1, 3 and 5. It carries no counter; its age is said with it.
7. A frame it does not take is no new picture: the silence rule runs on, and nothing is sent for it.

An entry goes to the engine whose frames the display takes, and a report or a refusal to the engine its frame came from. An engine
takes a display of version 3 for one once the first beat is in. A display that sends no beat for 2 s is shown no frame, so beats go on
while a frame is drawn or the drawing is short.

A display that `serve_display` runs is told of an entry that has no result (`entry_without_result`): one that went to no engine,
and one sent to an engine that was then lost, or that the other has gone on for, before a frame the display took gave its result.

A link that carries a frame in more than 2,000 ms is not one a display is served over: rule 2 refuses every frame, and the display
says that its picture is not updating.

**An order past the rule.** A term is its **generation** in the high 40 bits and the count within it in the low 24. A switch raises the count.
Only a person's order, that an engine serve although the other has not agreed (OA-REG-144), begins a later generation, and every engine says
it in its term. The generation is twice the time of the order in seconds since 1970, plus one for the second engine's order. What the other
engine confirmed after the last moment of the log the order went on with **may be missing**: entries made before the order may not stand. A
display that hears a term of a generation above 0 must say so until a person takes it away, and says it again for a later generation. A
display just started says it too, since it cannot know that nobody has checked. A switch within a generation states nothing.

A display is told the time of the order and not the time the log reached: that is in the engine's audit chain (OA-AUDIT-019).
