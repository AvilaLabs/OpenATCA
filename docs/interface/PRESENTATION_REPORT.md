# The presentation report

Version 1.5 (the lower minors are read as before; 1.1 adds the rows of the lists the display shows, section 2.2, 1.2 the smallest text the display drew, section 2.3, 1.3 the aural events it showed, section 2.4, 1.4 what the report had no room for, section 2.5, and 1.5 the alerts only the strip shows, section 2.6). This is how a display tells the OpenATCA engine what it showed of a frame. The engine
sends a presentation frame (`PRESENTATION_FRAME.md`); the display draws it and answers with one
report for each frame. The engine cannot see a screen. The report is the display's statement of
which required alerts and statuses are on it, and it is the only way the engine learns that a
controller cannot see one.

The reference code is the crate `oa-display-interface` (`encode_report`, `decode_report`). This
document is the authority; the crate follows it. The vectors in `docs/interface/vectors/report/`
are reports a display can check its own writer and reader against.

A report states what the display says it did. A display that lies defeats it. It checks nothing a
camera at the screen would check.

## 1. Conventions

- All integers are little-endian. `u8`, `u16`, `u32`, `u64` are unsigned; `i64` is two's
  complement.
- Times are nanoseconds since the Unix epoch (UTC), on the engine's clock.

## 2. Layout

A report is a 66-byte fixed part and the items.

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | magic | the bytes `OAPR` |
| 4 | 2 | major | 1 |
| 6 | 2 | minor | 0, 1 when the report states its list rows (section 2.2), 2 when it also states the smallest text it drew (section 2.3), 3 when it also states what it showed of the aural events (section 2.4), 4 when it left something out and says so (section 2.5), or 5 when an alert is shown by the strip alone (section 2.6) |
| 8 | 4 | report_len | length of the whole report in bytes: 66 plus 15 for each item, and in minor 1 two more and 3 for each row, in minor 2 four more, in minor 3 two more and 3 for each aural entry, in minor 4 two more and 6 for each entry of what was left out, and in minor 5 two more and 2 for each alert only the strip shows; at most 15,426 in minor 0, 16,196 in minor 1, 16,200 in minor 2, 19,274 in minor 3, 23,884 in minor 4 and 25,934 in minor 5 |
| 12 | 8 | display_seq | the display's own number of this report; one more each report |
| 20 | 4 | position | the position the display is: a unit number, 0 for none |
| 24 | 32 | frame_digest | the digest in the header of the frame the report answers |
| 56 | 8 | visible_ns | i64; the time the frame became visible: the engine's time of the frame plus what the display took to put it on the screen |
| 64 | 2 | item_count | number of items that follow, at most 1,024 (section 2.5 when the frame requires more) |

The display identity is `position` and `display_seq`. With more than one display on an engine each
display keeps its numbers apart from the others' (for example by a range of its own); the engine
does not check that they rise.

### 2.1 Item

An item is 15 bytes.

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 1 | section | 3 an alert, 4 a status: the frame's section |
| 1 | 1 | class | the alert's `net`, or the status's `kind` |
| 2 | 1 | subject | the status's `subject`; 0 for an alert |
| 3 | 2 | index | the record's place in its section of the frame, 0 first |
| 5 | 4 | key_a | the alert's `key_a`; 0 for a status |
| 9 | 4 | key_b | the alert's `key_b`; 0 for a status |
| 13 | 1 | outcome | 1 presented, 2 not presented |
| 14 | 1 | reason | 0 when presented; else why not (below) |

The reasons an item is not presented:

| Reason | Name | Meaning |
|---|---|---|
| 1 | off the visible area | its place is off the visible area and no row names it |
| 2 | list full | the list that would show it had no room for it |
| 3 | hidden under an allowed rule | the controller hid it under a rule the engine allows |
| 4 | not drawn | the display has no place that draws it, or did not draw it |

An item the display has a place for and drew is presented. A conflict alert whose pair has a row in
the list is presented whether or not its connector is on the map; the same holds for a terrain
alert and its list row and marker. An item of a class the display does not draw is not presented,
reason 4, and is not left out of the report for that.

The engine allows no hiding in this version: reason 3 is read, counted and, like the others, makes
the item not presented. The list of what a controller may hide is written when the engine allows
any.

### 2.2 List rows (minor 1)

A report of minor 1 has, after its items, a `u16` count of rows (at most 256) and then that many rows
of 3 bytes. A row is one line of a list the display shows, and the rows are in the order the display
draws them, each list from its top row, the conflict list before the terrain list:

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 1 | list | 1 the conflict list (the conflict pairs, then the mode C intruder pairs), 2 the terrain list |
| 1 | 2 | index | the alert the row is: its place in the alert section of the frame, 0 first |

A report that shows no list has a count of 0. A report of minor 0 has no rows, and a reader cannot tell
that from a display that shows no list: it is told the display did not say. The engine reads the rows and
does not act on them; a conformance check reads them to see that a display keeps the published order
(`CONFORMANCE_KIT.md`). That order is the frame's: the alerts of a net are written in the order of the
list (`PRESENTATION_FRAME.md`, section 3.3), and a display may put the alerts of one run of ties (the
`tie` byte of section 3.9) in either order.

### 2.3 Smallest text drawn (minor 2)

A report of minor 2 has, after its rows (a report that states text states its rows, possibly none), 4 bytes: two
`u16`, the smallest text the display drew in the frame, each as the angle the text subtends at the position's viewing
distance, in tenths of an arc minute.

| Offset after the rows | Size | Field | Meaning |
|---|---|---|---|
| 0 | 2 | quick | the smallest text read quickly (data blocks and alert rows); 0 when the display drew none |
| 2 | 2 | other | the smallest of all other text; 0 when the display drew none |

The engine cannot see a pixel or know the display's pixel pitch or how far the controller sits, so the angle is the
display's own statement, worked out from the pitch and the distance the position was set up for. The floors are 24.0 arc
minutes (240) for the text read quickly and 16.0 (160) for all other text (FAA-HF-STD-010A 5.6.3.2 and 5.6.3.1). The
engine counts the frames drawn with either class stated under its floor and acts on nothing else; the conformance kit
fails them (`CONFORMANCE_KIT.md`). A display that states a larger angle than it draws defeats both. A report of minor 0 or
1 states no text, and a reader cannot tell that from a display that did not say.

### 2.4 Aural events shown (minor 3)

A report of minor 3 has, after its text sizes (a report that states aural entries states its text), a `u16` count of
entries (at most 1,024) and then that many entries of 3 bytes: the event's place in the frame's aural section
(`PRESENTATION_FRAME.md`, section 3.13) as a `u16`, 0 first, and one byte, 1 when the display showed the event's
marker or 2 when it did not. There is one entry for each event of the frame whose phase is not a stop, in ascending
order of place; a stop has none. A display that plays nothing states what it showed: a mark on the screen for each
sound due (the reference display's, `OA-DSP-175`). A display that shows none says so by an empty list. A report of a
lower minor states none, and a reader cannot tell that from a display that did not say. The engine reads the entries
and counts them without acting on them (`OA-DIF-067`); the conformance check `aural_presented` fails an event stated not shown
(`CONFORMANCE_KIT.md`). The sound itself is the buyer's, and the engine cannot hear it.

### 2.5 What was left out (minor 4)

A frame may require more items than the 1,024 a report holds, or hold more sounding events than 1,024 entries. The
display still answers with one report. It holds the most urgent items, in the order of section 3 as before, chosen so:

1. terrain warnings and lost protections, and every alert of the nets with no grades but the three of line 2;
2. level bust, route conformance and special use airspace alerts, at most 128 of the three together
   (`REPORT_SINGLE_AIRCRAFT_FIRST`), the oldest by `start_ns` and of one start the first in the frame's order;
3. conflict alerts of the warning grade;
4. the level bust, route conformance and special use airspace alerts past the 128;
5. conflict and terrain cautions;
6. conflict advisories;
7. statuses.

What is left out first is the end of this list: statuses, then advisories, and so on up. The 128 is there because these
alerts are few in real traffic, but a thousand aircraft can be inside one special use area, and with no bound they would
leave a full report no conflict warning. The oldest go first because the three nets state no grade and share no measure
of urgency, and so that an alert keeps its item while it stands.

Where the room ends inside one of the seven, the first in the frame's order have items. A record whose place in its section
is over 65,535, the most `index` can name, has no item. The aural entries are the first 1,024 in the frame's order.

The report is then of minor 4 and has, after its aural entries (a report that states what it left out states them, possibly
none), a `u16` count of entries and then that many entries of 6 bytes:

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 1 | section | 3 alerts, 4 statuses, 11 aural events: the frame's section |
| 1 | 1 | class | the alert's `net`, the status's `kind`, or the `net` of the aural event |
| 2 | 4 | count | how many of that class the report has no item or entry for, at least 1 |

The entries are in ascending order of section, then class, one for each. A report that is whole is written as minor 3, so a
reader tells a full report from a whole one by its minor and by these entries. The engine refuses a report that leaves
items out and holds fewer than 1,024, and counts all that were left out as not presented (section 3).

### 2.6 Alerts only the strip shows (minor 5)

An aircraft in an alert may have no place for its data block, and then no tag, while a line of the strip names or counts
it (`ALT UAL12 AAL345 DAL8 +2`). Such an alert is presented, and the report says that it is not at its aircraft. A
report of minor 5 has, after what was left out (a report that states these states that, with a count of 0 when nothing
was), a `u16` count of entries and then that many `u16`: the `index` of the item of each such alert, ascending. An entry
names an alert the report has as presented. A report with none is written as a lower minor. The engine counts them and
does not act on them.

## 3. Required items

The items of a report are the required items of the frame it answers, each once, in the order of
the frame: the alerts in the frame's order, then the statuses. A frame that requires more than a report holds is
answered by a full report that counts the rest (section 2.5).

An alert or a status is required when the engine sets bit 0 of its `flags` in the frame
(`PRESENTATION_FRAME.md`, sections 3.3 and 3.4). The rule the engine follows:

- Every alert of every safety net is required: conflict alert, terrain, mode C intruder, level
  bust, route conformance, final monitor, wake cue, converging runway and special use airspace.
- A conflict probe result is not required. It is a planning aid: ERAM lists probe results for the
  controller who asks for them and does not sound them as an alarm, and a probe result may be
  cleared by the next cycle before anyone could act on it. The engine publishes it with bit 0 clear,
  so a display may draw it or not and no report names it.
- Every status that reports a failure, a limit, a loss or a degraded function is required. The one
  status that is not is the count of tracks not eligible for reduced separation (kind 19), which
  states a number and no failure.
- A status the engine adds is required unless the specification of its kind says not.

Every required item not presented is counted, by reason, by net and by status kind, whatever it is.
The standing status REQUIRED NOT PRESENTED (section 6) follows severity: it is not raised by a
conflict alert below the highest grade (warning) that was not presented because the list was full.
The conflict list is in order of grade, so a full list drops only the least urgent pairs, and its
heading says how many are not listed (`CA n (+k NOT LISTED)`), so the omission is shown. A warning
pair not presented, a pair of any other net, and any status not presented raise it, but for one: kind 30
(entry records missing from the audit chain) reported not drawn (reason 4), as a display made before the
kind reports it. It stands to the end of the session and would hold REQUIRED NOT PRESENTED up as long. It
is counted under its kind; with any other reason it raises the status. Items a full report left out raise it whatever
their grade, since nothing is known of them, but for the two statuses of section 6.

A display does not decide what is required. It reports every item the frame marks. A report that
does not list exactly those items is refused by the engine (section 5).

## 4. Versioning and refusal

- A report whose major version is not 1 is refused with `report_version_not_supported`.
- A report of minor 1 is read with its rows, one of minor 2 with its rows and its text sizes, one of minor 3 with
  those and its aural entries, one of minor 4 with those and what it left out, and one of minor 5 with those and the alerts only the strip shows. A
  report of a higher minor version is read: what it holds is that of minor 5 and any bytes after it are skipped. In a report of minor 0 bytes after the items are
  refused, in a report of minor 1 bytes after the rows, in a report of minor 2 bytes after the text sizes, in a
  report of minor 3 bytes after the aural entries, in a report of minor 4 bytes after what was left out, and in a report
  of minor 5 bytes after the alerts only the strip shows.
- A report is refused, with the reason named, for: shorter than the fixed part
  (`report_too_short`), wrong magic (`report_bad_magic`), a length that is not the bytes given or
  is over the limit (`report_length_mismatch`), an item count over the limit or items that do not
  fit the bytes (`report_items_truncated`), a section that is neither 3 nor 4
  (`report_bad_section`), an outcome that is neither 1 nor 2 (`report_bad_outcome`), a presented
  item with a reason or a not presented item whose reason is not 1 to 4 (`report_bad_reason`),
  items not in strictly ascending order of section, then index (`report_items_out_of_order`), and
  bytes after the items in minor 0, after the rows in minor 1 and after the text sizes in minor 2 (`report_trailing_bytes`), a
  report of minor 1 with no room for its row count, a count over 256 or rows that do not fit the
  bytes (`report_rows_truncated`), a row whose list is neither 1 nor 2 (`report_bad_row_list`), and a report of minor 2 with no room for its text sizes
  (`report_text_truncated`), a report of minor 3 with no room for its aural entries, a count over 1,024, entries that are
  not in ascending order of place or that state aural entries without text sizes (`report_aural_truncated`), an
  entry whose outcome is neither 1 nor 2 (`report_bad_aural_outcome`), entries of what was left out that do not fit the
  bytes, are not in ascending order, name another section, count 0 or come with no aural entries stated
  (`report_bad_left_out`), and entries of the alerts only the strip shows that do not fit the bytes, are not in ascending
  order, name no alert the report has as presented or come with no aural entries stated (`report_bad_strip_only`).

## 5. What the engine does

The engine takes every report through one entry point, whatever display sent it.

1. **The form.** The report is decoded (section 4). A report that is not well formed is refused
   by its reason and counted; nothing else is made of it.
2. **The frame.** The engine keeps the digest, time and required item counts of its last 16
   frames. A report whose `frame_digest` is not one of them names a frame the engine did not send,
   or sent too long ago: it is refused as `report_frame_unknown` and counted. A second report for
   a frame already answered is refused as `report_repeated`. A report that does not list the
   frame's required alerts and statuses, each once, is refused as `report_items_mismatch`. A full report is held to the
   same by its items and its counts together (section 2.5).
3. **The time.** A report is on time when `visible_ns` is no more than 250 ms after the engine's
   time of the frame, the response limit (`DISPLAY_INTERFACE.md`, conformance kit). A later one is
   late: it is read and its items counted, but it is not a good report.
4. **The count.** Each required item not presented is counted under its reason: off the visible
   area, list full, hidden under an allowed rule, not drawn.
5. **The text.** A report of minor 2 is counted as stating its text, and counted once more when either class is
   stated under its floor (section 2.3), whatever its time.

A good report is one that passes steps 1 to 3 and is on time.

The input log holds each report as record kind 41: 8 bytes, little-endian, giving the number of the
frame the engine matched the report to by its digest (0 for none), then the report's own bytes. The
number is there because a replay cannot match by digest: the digest of a frame covers the results of
the entries typed on the console, which a replay does not type again. A replay takes the report for
the frame the run matched it to, and so raises the same statuses and counts the same items.

## 6. DISPLAY NOT PRESENTING

The engine raises the standing status DISPLAY NOT PRESENTING (frame status kind 20) when 4
consecutive frames have gone without a good report, and clears it with the first good one. It
watches only a display that has reported once: a run with no display that reports has no such
status, and one that reports and then stops is the case it is for. The status is a failure status:
it is required, ranked with the engine's other statuses, shown on the banner like the other failure statuses (each has a line of its own there, so it never runs out of room on the strip), and carries
its own message number (`docs/operations/messages.toml`).

The number 4 comes from the frame period and the response limit. The engine updates once a second and a
display answers inside 250 ms at the 95th percentile, so one frame in twenty may be late without a fault. Four in a
row by chance is one in 160,000 frames, about once in 44 hours of running; three would be once in two hours. The
status stands in the frame five seconds after the last good report, the same five seconds as the engine's
picture-frozen limit, so a display that has stopped is named no later than an engine that has.

While the latest accepted report on time holds required items not presented that raise it (section
3: not a conflict pair below warning that found the list full, nor kind 30 not drawn), a second standing status (kind 21,
REQUIRED NOT PRESENTED) carries the counts of those items by reason, and as `NOT REPORTED` of those a full report left out. It clears
with the first report on time that holds none.

The two statuses do not raise one another or themselves. An item of kind 20 or 21 reported not
presented is counted, by its reason and under its kind, and is left out of the items that decide
kind 21: a status that raised itself whenever it was not presented would hold itself up for good.

## 7. What the reference display reports

The reference display builds its report after the draw from what it placed, not from the frame it was
sent. An item is presented when:

- a conflict alert has a connector on the map or a row in the conflict list (the list holds the first rows in
  its order; a pair past them with no connector is list full);
- a terrain alert has a row in the terrain list or its marker on the map (list full when neither);
- the aircraft of a level bust, route conformance or special use airspace alert is on the display's map and its row of alert tags is in the
  picture, on its data block or beside the symbol of an aircraft that has none (off the visible area when the aircraft is
  off the map, not drawn when its block found no place), or the strip's line of that kind (`ALT`, `RTE`, `SUA`) is whole on
  the track-loss row and names or counts every aircraft with such an alert (then section 2.6 says so);
- a final monitor alert has its marker among the first the display had room for, at a position it knows;
- a wake cue alert has its cue, and a converging runway alert its ghost, among those it drew;
- a banner status has a banner line (the two statuses of this section among them), a status of the strip its words on the track-loss row as it was fitted
  (off the visible area when the row was cut short of them), an inhibition the outline and label of its area, and
  the mode, the loss of surveillance and the not-provided notice their own rows.

The reference display states its aural entries (minor 3): for each event that sounds, shown when its mark is on the
strip (`OA-DSP-175`) and not shown when it had no room for it, and an empty list for a frame with none.

The reference display states its text (minor 2) against 350 micrometre pixels seen from 500 mm, the scope's default
profile: 24.1 arc minutes for the 10 pixel data block and strip safety row, the smallest text it draws that is read quickly,
and 16.8 for the 7 pixel rows of the strip, the smallest of the rest. The safety row of the status strip was raised from 8
to 10 pixels (its row pitch from 12 to 14) to meet FAA-HF-STD-010A 5.6.3.2: at 500 mm 8 pixels is 19.3 minutes, under the
24.0 floor. That widens the strip's minimum frame to 1,200 pixels and its least height to 604.

The reference display states its rows (minor 1): the conflict list's rows as it drew them, the first
rows of the list in its order, and the terrain list's rows in the order it draws them (warnings and
protection losses before cautions, each group in the frame's order).

A mode C intruder alert is presented like a conflict pair: a connector tagged `MCI` between the two
aircraft and a row in the conflict list, after the conflict pairs, in the frame's order for its own net
(the row reads `MCI` and the two addresses in hex, since the frame carries no row text for it, and
`SUPPRESSED` when a controller suppressed the pair). The list
holds the same rows for both, so intruders past the rows are list full. A special use airspace alert is
presented by the tag `SUA`, our own short text (no ERAM reference names a data block text for it), in
the red row of tags above the block of the aircraft it is about, after `CA`, `LA`, `ALT` and `RTE`;
it needs the row of tags in the picture or its line on the strip, like the level bust tag. A display without a scope
reports every alert not drawn.

## 8. Vectors

`docs/interface/vectors/report/` holds each vector as a `.hex` file of 32 bytes per line and a
`.txt` file saying what it holds.

| Vector | What it checks |
|---|---|
| `all_presented` | an alert and two statuses, each presented |
| `not_presented_reasons` | one item for each of the four reasons |
| `no_items` | a frame with no required item |
| `rows_listed` | minor 1: an alert and a status presented, with the rows of the conflict list and the terrain list |
| `text_stated` | minor 2: the same, and the smallest text drawn, 24.0 and 16.8 arc minutes |
| `aural_stated` | minor 3: the same, and two aural events, the one at place 0 shown and the one at place 2 not shown |
| `left_out_stated` | minor 4: the same, and 70,000 conflict alerts, two feed statuses and one conflict sound left out |
| `strip_only_stated` | minor 5: the same, and the alert at place 0 shown by the strip alone |
| `refused_bad_magic` | refused: `report_bad_magic` |
| `refused_major_two` | refused: `report_version_not_supported` |
| `refused_bad_reason` | refused: `report_bad_reason` |
| `refused_out_of_order` | refused: `report_items_out_of_order` |

## 9. When no frame arrives

A report answers a frame, so while no frame arrives there is no report, and nothing in it can state what the display shows
then. The format is unchanged: a released report is read as before (RULESET D7). The display's own rule for the silence is in
`PRESENTATION_FRAME.md`, section 8. The engine is not told by a report that a display shows the silence notice, and cannot be:
a display that has stopped hearing the engine has nothing to answer, and the engine's own view of it is the rule of section
6 (missed frames, DISPLAY NOT PRESENTING). The conformance kit has the display state what it shows while frames are not
arriving, through its trait and not through a report (`CONFORMANCE_KIT.md`, section 1 and the three checks of the silence),
so the check is additive: no report, vector or byte of this document changes.
