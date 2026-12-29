# The entry request

Version 1.0. This is how a display tells the OpenATCA engine what the controller entered. The
engine answers in the entry-results section of the next presentation frame
(`PRESENTATION_FRAME.md`, section 3.6). A display sends one request for each entry. It does not
send keystrokes or typed text: the reference display's typed console reads its words into a
request, and a display with menus and a trackball builds the same request.

The reference code is the crate `oa-display-interface` (`encode_request`, `decode_request`). This
document is the authority; the crate follows it. The vectors in `docs/interface/vectors/entry/`
are requests a display can check its own writer and reader against.

## 1. Conventions

- All integers are little-endian. `u8`, `u16`, `u32`, `u64` are unsigned; `i32` is two's
  complement.
- A name is 8 bytes: printable ASCII 0x21 to 0x7E, then zero bytes to the end. All zero is no name.
- A text is one length byte (0 to 32) then that many printable ASCII bytes (0x20 to 0x7E).
- Positions are degrees times 10^7. Altitudes are feet.

## 2. Layout

A request is a 37-byte fixed part and the arguments.

| Offset | Size | Field | Meaning |
|---|---|---|---|
| 0 | 4 | magic | the bytes `OAER` |
| 4 | 2 | major | 1 |
| 6 | 2 | minor | 0 |
| 8 | 4 | request_len | length of the whole request in bytes, 37 and over, at most 4096 |
| 12 | 8 | display_seq | the display's own number of this request; the engine echoes it |
| 20 | 2 | kind | what the entry is (section 3) |
| 22 | 2 | flags | bit 0: preview, ask what the entry would do and change nothing; other bits 0 |
| 24 | 4 | position | the position the display claims: a unit number, 0 for none |
| 28 | 8 | principal | the controller the display claims at the position, a name; all zero for none |
| 36 | 1 | arg_count | number of arguments that follow |

Each argument is a one-byte tag, then its value:

| Tag | Type | Bytes after the tag |
|---|---|---|
| 1 | u8 | 1 |
| 2 | u32 | 4 |
| 3 | i32 | 4 |
| 4 | u64 | 8 |
| 5 | name | 8 |
| 6 | point | 8: latitude i32, longitude i32 |
| 7 | text | 1 + the length |

The arguments of a kind are in the order, count and types the table in section 3 gives. A kind's
table may end with a run: the same type, repeated, between a stated least and most. The count of
arguments is the length of the fixed arguments plus the run.

### 2.1 Worked example

`vectors/entry/select.hex`, SELECT A1B2C3 at position 1 by controller ALICE, display sequence 7:

```
4f414552            magic OAER
0100 0000           major 1, minor 0
2a000000            request_len 42
0700000000000000    display_seq 7
0200                kind 2, select
0000                flags 0
01000000            position 1
414c494345000000    principal ALICE
01                  one argument
02 c3b2a100         tag 2 (u32), address 0x00A1B2C3
```

## 3. Kinds

Each kind is one entry the console grammar and the session grammar can express. `addr` is an
aircraft address (u32, 1 to 0x01FFFFFF). `unit` is a unit number (u32). In a control entry,
`principal`, `role` and `reason` are the first three arguments: `principal` u64, `role` u8 (1
monitor, 2 operate, 3 configure) and `reason` a text of 1 to 32 bytes.

| Kind | Name | Arguments (in order) |
|---|---|---|
| 1 | next | none: step the session on |
| 2 | select | addr |
| 3 | actor | unit (1 or 2) |
| 4 | set assigned altitude | feet i32 |
| 5 | clear assigned altitude | none |
| 6 | set interim altitude | feet i32 |
| 7 | clear interim altitude | none |
| 8 | offer handoff | unit (1 or 2) |
| 9 | accept handoff | unit (1 or 2) |
| 10 | take handoff | unit (1 or 2) |
| 11 | cancel handoff | unit (1 or 2) |
| 12 | request point-out | unit (1 or 2) |
| 13 | approve point-out | unit (1 or 2) |
| 14 | refuse point-out | unit (1 or 2) |
| 15 | cancel point-out | unit (1 or 2) |
| 16 | undo last (intent form) | none |
| 20 | undo | none |
| 21 | enter: confirms a pending take | none |
| 22 | quit | none |
| 30 | range and bearing line | two anchors, each an addr (u32) or a point |
| 31 | halo | addr, radius in tenths of a nautical mile (u32, 1 to 1000) |
| 32 | separation readout | addr, addr |
| 33 | history trail length | positions u8 |
| 34 | quick look | name of a unit or sector (capital letters and digits) |
| 35 | clear tools | u8: 0 lines, 1 halos, 2 separation readouts, 3 looks, 4 all |
| 40 | suppress alert for the pair | addr (the other aircraft; the selected flight is the first) |
| 41 | restore the pair | suppression number u32 |
| 50 | group suppression | control entry, seconds u32 (over 0), then 1 to 64 addr |
| 51 | area inhibit | control entry, seconds u32 (over 0), low feet i32, high feet i32, then 1 to 32 points |
| 52 | terrain volume inhibit | control entry, volume u32 (over 0) |
| 53 | terrain aircraft inhibit | control entry, addr, case u8 (1 VFR, 2 IFR cancelled, 3 below minimum known) |
| 54 | terrain function inhibit | control entry |
| 55 | remove a control | control entry, kind u8 (0 pair, 1 group, 2 area, 3 terrain, 4 terrain aircraft, 5 terrain all, 6 emergency acknowledgment), id u32 |
| 56 | acknowledge an emergency alert | control entry, addr u32 (the aircraft), code u32 (the emergency's Mode 3/A code, four octal digits: 0o7700, 0o7600, 0o7500 or 0o7400) |
| 60 | sectors list | none |
| 61 | sectors move | position name, then 1 to 128 sector names |
| 62 | sectors undo | none |
| 63 | sectors plan | as 61: what the move would do, changing nothing |
| 64 | sector cutover | sector name, then the callsigns whose differences from legacy are accepted, none or more; in a switch-over session, from the supervisor position |
| 65 | sector rollback | sector name; as 64 |
| 70 | hold enter | hold fields (below) |
| 71 | hold amend | hold fields |
| 72 | hold expect-further-clearance | hour u8, minute u8 |
| 73 | hold no expect-further-clearance | none |
| 74 | hold cancel | none |
| 75 | holds list | none |
| 76 | holds at a fix | fix name |
| 80 | sign in | unit (1 or 2), controller name |
| 81 | sign out | unit |
| 82 | relief offer | unit, controller name |
| 83 | relief accept | unit, controller name |
| 84 | relief cancel | unit |
| 85 | relief briefing page | unit, page u32 (1 and over) |
| 90 | range | nautical miles i32 |
| 91 | range step | inward u8 (0 out, 1 in) |
| 92 | centre | point |
| 93 | centre on a fix | fix name |
| 94 | centre by | north i32, east i32 (hundredths of a nautical mile) |
| 95 | viewing profile | pixel pitch micrometres u32, viewing distance millimetres u32 (each 1 to 65535) |
| 100 | special use area | area name text (type letter R, P, W, A, M or U, a hyphen, the designation; 3 to 16 bytes), u8 (0 active, 1 inactive) |
| 110 | track start | none; acts on the selected aircraft |
| 111 | track start at | point; the point must be on the globe |
| 112 | track drop | none; acts on the selected aircraft |
| 113 | track suspend | none; acts on the selected aircraft |
| 114 | track coast | callsign (one to eight uppercase letters or digits) of a flight not in surveillance, point of its last report, age of the report in seconds u32 (0 to 7200), speed in knots u32 (1 to 700); names its flight by callsign and acts on no selection |
| 115 | track free | none; acts on the selected aircraft |
| 120 | departure release | none; acts on the selected flight |
| 121 | departure withdraw | none; acts on the selected flight |
| 122 | departure hold for release | expected delay in minutes u32 (0 for none stated, to 1440); acts on the selected flight |
| 123 | departure release time | minutes ahead u32 (1 to 1440); acts on the selected flight |
| 124 | departure clearance void time | minutes ahead u32 (1 to 1440); acts on the selected flight |
| 125 | track tag | callsign (one to eight uppercase letters or digits) of the flight, key u32 of the target (an aircraft address 1 to 0xFFFFFF or a radar handle 0x40000000 to 0x7FFFFFFF); names its flight by callsign and its target by key |
| 126 | track tag at | callsign of the flight, point; the first target that reports within 2 NM takes the tag |
| 130 | auto-acquisition area | area name (one to eight uppercase letters or digits), u8 (0 on, 1 off) |
| 131 | emergency mark | none (the selected aircraft), or the key u32 of a track |
| 132 | emergency end | number u32 of the emergency, reason text; for a mark not on the selected aircraft the first word of the reason is its callsign or key |
| 133 | emergency nature | number u32, text (1 to 32 of A to Z, 0 to 9, space and `. , - /`) |
| 134 | emergency pilot's desires | number u32, text (the same) |
| 135 | emergency fuel remaining | number u32, minutes u32 (0 to 1440) |
| 136 | emergency persons on board | number u32, count u32 (0 to 999) |
| 137 | emergency move | number u32; the mark goes to the selected aircraft |
| 138 | emergency checked | number u32, then none or up to 31 more: what each of those marks says to check has been read; no other mark is touched, and none where a line of one came up under 2 s before |
| 139 | emergency passed | number u32, then none or one name, the callsign of the flight passed, needed where two flights of the mark are due |
| 140 | emergency aircraft type | number u32, text (2 to 4 of A to Z and 0 to 9) |
| 141 | emergency clear | number u32, text (NATURE, DESIRES, FUEL, PERSONS or TYPE): set back to NOT OBTAINED |
| 142 | emergency list | page u32 |
| 143 | emergency of a flight | name (the callsign, 2 to 8 letters and digits), then none or one text, the plan number that tells two flights of that name apart; the flight need not be on any track, and a name no flight has, or that the entry cannot tie to one of several, is marked as typed |
| 144 | lost records acknowledged | none; the status ENTRY NOT AUDITED goes until another entry record is missing from the audit chain |
| 150 | entry to a neighbouring facility | name (its designator, four characters), name (HANDOFF, ACCEPT, RETRACT, POINTOUT, CANCEL, APPROVE or REFUSE), then for HANDOFF and POINTOUT none or one name, the sector, two letters or digits; about the selected flight (OA-IFC-035) |

The track entries (110 to 113, 115, 120 to 124) name no aircraft in the request: they act on the aircraft
the position has selected, and are refused when another position owns it (`docs/design/TRACK_CONTROL.md`).
The coast entry (114) names its flight by callsign, since a flight not in surveillance cannot be selected. The tag entries (125, 126) name it by callsign too, and the target by key or point, since a target that carries no flight cannot be selected.

Hold fields, in order: fix name, course degrees u32 (1 to 360), turn u8 (0 right, 1 left), leg
kind u8 (0 seconds, 1 tenths of a nautical mile), leg u32 (0 to 65535), has altitude u8, altitude
feet i32 (0 when none), has efc u8, efc hour u8 (0 to 23), efc minute u8 (0 to 59). A has flag is
0 or 1.

Kinds 4 to 16 may carry flags bit 0 (preview). On any other kind it is refused.

## 4. What the engine checks

The engine takes every request through one entry point, whatever display sent it, in this order.

1. **The form.** The request is decoded (section 5). A request that is not well formed is not an
   entry: nothing is made of it and it is logged only as received.
2. **The claim.** Kinds 1, 3, 22 and 80 to 85 carry no claim to check. For every other kind: a
   request with position 0 and no principal states no claim and passes. A principal with no
   position is refused. A position that is not the unit the console acts for (the last `actor`
   entry) is refused. Where the run was given a controller registry, the principal must be the
   controller signed in at the position; where it was not, a principal cannot be confirmed and is
   refused.
3. **The values.** Each value is checked by the rules the console grammar has always held, and a
   refusal gives the grammar's own text: an address outside 1 to 0x01FFFFFF, a unit outside 1 and
   2, a halo radius outside 0.1 to 100 nautical miles, a point outside the globe, a control
   without a reason of 1 to 32 characters or with no seconds, a hold course outside 1 to 360 or a
   time outside 0000 to 2359, a name that is not one to eight capital letters or digits, a page
   below 1. An argument whose value no grammar text states (a role of 9, say) is refused with
   "entry argument is outside what the entry takes; check the entry".

   Each value rule is one function, which the console grammar calls on the number it has read from
   typed text and the entry point calls on the number the request carries: `check_address`,
   `check_unit` and `point_in_range` in `oa-display`'s console grammar; `check_course`,
   `check_hhmm`, `turn_from_code` and `leg_from_code` for holds; `check_seconds`, `check_reason`,
   `push_member`, `push_vertex`, `check_volume` and `role_from_code` for control entries;
   `check_unit` and `check_page` for sign-in; `check_pitch` and `check_distance` for views;
   `status_from_code` for special-use airspace; and `SectorNames::push` for the sectors of a move.
   A test feeds each boundary value through the typed line and through a request and requires the
   same action or the same refusal text.
4. **The flight.** A select names an aircraft on the engine's current frame. An address not on it is
   refused with "selection address is not in the current controller view; check the id", as a typed
   select for it was. Every other flight entry acts on the selected flight, bound to it by its full
   identity and the generation of the frame it was selected on, as it has been since the first
   controller entry; a request cannot name a flight any other way.

The refusal of step 2 reads "entry claims a position that is not the actor; enter ACTOR first" or
"entry claims a controller who is not signed in at its position; SIGNIN first". Where the run was
given a controller registry, a request that claims nothing (position 0, no principal) is refused with
"entry states no position, and this session needs a controller signed in; SIGNIN, then ACTOR", unless
it changes nothing but what is shown: `select`, the tools (30 to 35), the lists of sectors, holds and
emergencies (60, 75, 76, 142) and the plan of a sector move (63). A conflict-alert control names its
principal in its arguments; there it must be the claimed position.

An entry that is taken is recorded on the engine's entry chain before it takes effect and is
accepted only once that record is on disk, as before.

## 5. Versioning and refusal

- A request whose major version is not 1 is refused with `request_version_not_supported`.
- A request of a higher minor version is read: the arguments are those of minor 0, and any bytes
  after them are skipped. In a request of minor 0 bytes after the arguments are refused.
- A request is refused, with the reason named, for: shorter than the fixed part
  (`request_too_short`), wrong magic (`request_bad_magic`), a length that is not the bytes given or
  is over 4096 (`request_length_mismatch`), a kind this version does not define
  (`request_unknown_kind`), a flag bit this version does not define or preview on a kind that is
  not an intent (`request_bad_flags`), an unknown argument tag (`request_unknown_argument_tag`),
  arguments that run past the request (`request_arguments_truncated`), arguments that are not
  those of the kind in count or type (`request_wrong_arguments`), a text over 32 bytes or with a
  byte outside 0x20 to 0x7E (`request_bad_text`), a name with a byte outside 0x21 to 0x7E before its
  zero padding or any byte after it (`request_bad_name`), and bytes after the arguments in minor 0
  (`request_trailing_bytes`).

## 6. The answer

The engine answers each request in the entry results of the next frame, on channel 1 (operator
console): the result's `entry_seq` is the request's `display_seq`. A display matches its request to
its result by that number. A result for an entry that waits for its record is first sent as
recording and later as accepted, recording late or not recorded, each under the same number
(`PRESENTATION_FRAME.md`, section 3.6). Each result is said again in the frames of the next 10 s, so
a display never uses a number a second time, also after it was started again: the first frame after
the entry could give it the result of the one before. A number made from the time of its start is
enough. The engine does not check that a display's numbers rise or differ. With more than one
display on an engine the frame carries no display name, so each display must keep its numbers apart
from the others' (for example by a range of its own). No display uses 0, which is the number of a
result that answers no request (`PRESENTATION_FRAME.md`, section 3.6).

## 7. Log

The engine logs each request it takes, as the bytes of this document, before anything the entry
does. A replay reads the entry from the log and does not read the console grammar. A log written
before this version holds the console's row text as `Console` records; these replay as they always
did.

## 8. Vectors

`docs/interface/vectors/entry/` holds each vector as a `.hex` file of 32 bytes per line and a
`.txt` file saying what it holds.

| Vector | What it checks |
|---|---|
| `select` | a select at a position by a principal |
| `assign_altitude` | a signed argument |
| `preview_handoff` | the preview flag on an intent |
| `range_and_bearing` | an anchor that is an address and an anchor that is a point |
| `group_suppression` | a control entry with a text and a run of addresses, no claim |
| `hold_enter` | a name, flags and optional fields |
| `track_drop` | a track entry with no argument |
| `track_start_at` | a track entry with a point |
| `track_coast` | a track entry with a name, a point and two numbers |
| `track_tag` | a track entry with a name and a key |
| `track_tag_at` | a track entry with a name and a point |
| `sector_cutover` | a sector's cutover, one name |
| `sector_rollback` | a sector's rollback, one name |
| `refused_bad_magic` | refused: `request_bad_magic` |
| `refused_major_two` | refused: `request_version_not_supported` |
| `refused_unknown_kind` | refused: `request_unknown_kind` |
| `refused_wrong_type` | refused: `request_wrong_arguments` |
