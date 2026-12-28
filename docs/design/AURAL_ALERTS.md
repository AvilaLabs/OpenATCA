# Aural alerts: the written list

Row w2-69, OA-CA-083, OA-CA-084, OA-CA-086, OA-MSAW-208, OA-TRK-460, OA-ADSB-179, OA-DIF-032 to OA-DIF-034, OA-DIF-045, OA-DSP-175, OA-DSP-180.

The engine decides when an alert is to be heard and when it is to stop; the display only plays. The
display interface (`docs/interface/PRESENTATION_FRAME.md`, section 11) carries one aural event for each
sound that is due. The sound's design, its volume and its playback belong to the buyer. This page is the
list of alerts the engine raises that ERAM or STARS sound, what ends each sound, and what the engine will
not sound. The conformance kit (`docs/interface/CONFORMANCE_KIT.md`) holds a display and an engine to it.

## What is public and what is not

The alerts themselves are public. Whether and how ERAM and STARS sound them is not:

- JO 7110.65BB (the controller's order) names the conflict alert, the Mode C intruder alert and the
  minimum safe altitude warning of both systems and says what the controller does when one is shown:
  5-13-1 (ERAM conflict alert and Mode C intruder), 5-13-2 (E-MSAW), 5-14-6 (STARS conflict alert and Mode C
  intruder) and 5-14-7 (STARS MSAW). It treats the controller's suppression of a pair as the
  acknowledgment of the alert (5-13-1 and 5-14-6). It gives no tone, no repetition and no stop rule.
- JO 7210.3EE 12-6-7 and 12-6-12 set the Mode C intruder parameters; the thresholds are not public.
- `docs/DEMO_FIDELITY.md` records that no public primary source establishes ERAM wording, colour or sound,
  and that the ERAM and STARS operator manuals were not available in the public sources reviewed. The
  only public description of a conflict alert sound is the community's vNAS/CRC STARS manual: a blinking
  marker and a recurring tone until a click acknowledges it. CRC is a simulator, its conflict logic is its
  own, and it has no MSAW (`docs/DEMO_FIDELITY.md`, STARS-20 and STARS-21). It is community comparison
  material only; nothing below is presented as ERAM's or STARS's own sound.

So the list below is the product's. Each row says which part is public, which is not, why, and the next
step. Where nothing public says what ERAM or STARS do, the row is marked **not public** and the rule is the
engine's own, labelled ours, for a facility to adapt. No source is invented.

The reasons for the rules that are ours are public ones:

- **A sound stays until the controller acts.** BFU 10/2004 (Ueberlingen): the warning is to be impossible
  to miss and to sound until acknowledged (`docs/M5_DESIGN.md`).
- **A sound is not the same for every severity.** NTSB AIR-26-02 (finding 48, recommendation A-26-20): the
  alert the DCA controllers heard was the same whatever its severity. The event states the grade so a
  display can make the three sound alike or differently; the engine states no sound.
- **A sound is not made for aircraft that are moving apart.** NTSB AIR-26-02, section 1.7.8.4, on alerts
  for diverging aircraft; FAA TC-07/22 and HFES 2008 (a controller needs about 20 s to call and an
  aircraft to start to move) on nuisance alerts.

## The list

Every alert the engine raises for which the list says a sound is due. An entry is a **kind** (the value of
the event's `kind`), the alert it comes from (its `net`) and the alert's identity (net, the keys, and the
alert's start: the same key the alert list of the frame uses).

| Kind | Name | Net | Public source of the alert | Public source of the sound | Grade | Start | Stop | Diverging |
|---|---|---|---|---|---|---|---|---|
| 1 | Conflict alert | 0 | JO 7110.65BB 5-13-1 (ERAM), 5-14-6 (STARS) | Not public for ERAM or STARS (see above). Community: vNAS/CRC STARS manual, a recurring tone until a click acknowledges it. | 1, 2, 3: advisory, caution, warning (`oa_ca::grade::Grade`, OA-CA-074), the alert's own | The first frame the alert is listed unacknowledged and its pair is not diverging | The controller suppresses the pair, or inhibits it (area, volume, group or function), or the alert closes, or the pair diverges | Silent while the pair is diverging; stops once when it begins to |
| 2 | Terrain (MSAW) warning | 1 | JO 7110.65BB 5-13-2 (E-MSAW), 5-14-7 (STARS MSAW inhibit) | Not public for ERAM or STARS. CRC has no MSAW. | 3 for a warning or a protection loss, 2 for a caution | The first frame the alert is listed unacknowledged | The controller inhibits the aircraft's terrain alert (acknowledges it), or the alert closes | None: a terrain alert is one aircraft's and has no pair |
| 3 | Mode C intruder alert | 2 | JO 7110.65BB 5-13-1 (ERAM), 5-14-6 (STARS); parameters JO 7210.3EE 12-6-7 and 12-6-12 (thresholds not public) | Not public for ERAM or STARS | 0: the net has no grades | The first frame the alert is listed unacknowledged and its pair is not diverging | The controller suppresses the pair (`CA_SUPPRESS`, OA-CA-085), or the alert closes, or the pair diverges | Silent while the pair is diverging; stops once when it begins to |
| 4 | Emergency code | 10 | JO 7110.65BB 5-2-3 (7700), 5-2-4 (7600), 5-2-5 and 10-2-6 (7500), 5-2-6 (7400). The order names the words the data block shows in place of the code (below); 10-2-5 says ERAM blinks an emergency indicator for 7700 | Not public for ERAM or STARS. The order says nothing of a sound. | 0: the net has no grades | The first frame the alert is listed: the track's held Mode 3/A code, or its ADS-B emergency status, states the emergency. A controller's mark states it too and counts as acknowledged, so it makes no sound (OA-CA-096) | The code (and the status) leaves the emergency value, or the track is lost: alert closed; or a controller acknowledges the aircraft's alert (`EmergencyAcknowledge`, audited), which stops the sound only | None: an emergency code is one aircraft's and has no pair |

The nets are the interface's: `NET_CONFLICT_ALERT` 0, `NET_TERRAIN` 1, `NET_MODE_C_INTRUDER` 2 and
`NET_EMERGENCY_CODE` 10 (`docs/interface/PRESENTATION_FRAME.md`).

**Why not public, and the next step.** Each of the four "sound" cells above is not public because the
FAA has not published the ERAM or STARS operator manuals or the human-factors reports that give tones, and
nothing in the order sets a sound. The next step is the buyer's: a facility holds its own site documentation,
and an FAA technical document under agreement would settle each cell. Until then the kit holds the sound to
the rule written here and states in its first line that it checks what a display says it did.

### What the engine raises that this list does not sound

The engine raises these alerts. No public source says ERAM or STARS sound them, so the engine states no event
for them, and a display plays nothing for them. Adding a sound for one is an entry in the table above with its
source, a kind, a rule and a kit scenario; the check `aural_stated` then reads it.

| Alert | Net | Why it has no sound here |
|---|---|---|
| Level bust | 4 | Not public: no source says the sound |
| Route conformance | 5 | Not public |
| Final monitor | 6 | Not public (STARS final monitor aid; the order does not give a tone) |
| Wake cue | 7 | Not public; not a controller alert in the order |
| Converging runway (CRDA) | 8 | Not public |
| Conflict probe | 3 | A planning aid, not an alert; not required |
| Special use airspace | 9 | Not public |

### Emergency codes

The engine raises an emergency-code alert (OA-CA-086) for a track whose transponder or ADS-B report states an
emergency. Public part: JO 7110.65BB 5-2-3 to 5-2-6 name the codes and the words the automation shows in place of
the code in the data block. Not public: any sound, and how a controller acknowledges one. The order says nothing of
either (10-2-5 says only that ERAM blinks an emergency indicator in the data block for 7700).

| Emergency | Code | The engine's alert text | ERAM data block | STARS and MEARTS data block | Source |
|---|---|---|---|---|---|
| General emergency | 7700 | `EMERGENCY 7700` | `EMRG` | `EM` | 5-2-3, 10-2-5 note |
| Radio failure | 7600 | `RADIO FAILURE 7600` | `RDOF` | `RF` | 5-2-4 |
| Hijack, unlawful interference | 7500 | `HIJACK 7500` | `HIJK` | `HJ` | 5-2-5, 10-2-6 |
| UAS lost link | 7400 | `UAS LOST LINK 7400` | `LLNK` | `LL` | 5-2-6 |

The alert text is the engine's own, `<aircraft> <words>` (the aircraft is its callsign or six-digit address); it is
not ERAM's or STARS's screen, which is not public. The words ERAM and STARS give are in the table to say what the
alert is for. The display also draws its own word of the code beside the symbol (`HIJK`, `RDOF`, `EMRG`, `LLNK`;
`oa_display::core::traffic::emergency_word`, OA-DSP-084), and the reference display reports the alert as shown only
when it drew that word.

**A controller's mark (ours, OA-CA-094 to 100).** A pilot may declare an emergency by voice and squawk nothing
(JO 7110.65BB 10-1-1 c, 10-2-5 a). A controller marks it; the mark is a third source that ranks as a general
emergency and lowers no other. It is entered by the person who would acknowledge it, so it is listed
acknowledged and makes no sound, and an alert already sounding for 7700 stops; a code or status that raises a
higher emergency is a new alert and sounds. Ending a mark leaves what the code and status state, unacknowledged
unless a controller acknowledged it by command. A mark quiets a general emergency only: radio failure or lost link
keeps its own alert and sound beside it.

**Source and state.** Two independent sources state an emergency (`oa_track_core::emergency`, OA-TRK-460):

1. The held Mode 3/A code of the track (the tracker's, which a report with no code does not clear): 7400, 7500, 7600 or
   7700. A same-time conflict of codes keeps the emergency code among them, so a conflict never hides it, 7400
   included: the tracker's conflict level of 7400 is 5, the next number after the four recorded ones (2 to 4 stand
   for 7600, 7700 and 7500 in rows already written), and the level that stands in a conflict is the one of highest
   precedence, `ident_conflict_rank`: 7500, then 7700, then 7600, then 7400, then ordinary codes. A code that is
   old is still held and still states the emergency, since only a newer code replaces it.
2. The ADS-B emergency status (DF17 type code 28 subtype 1, OA-ADSB-179): general emergency and downed aircraft state 7700,
   no communications 7600, unlawful interference 7500. Lifeguard and minimum fuel state none: they are priority statuses
   with no Mode 3/A code, and no public source says ERAM or STARS flag them. Reserved states none. The status reaches
   the session as its own input event, `EventKind::EmergencyStatus` (row `EMERGENCY` in the normalized text, tag 9
   in the input log), from a surveillance source with an address and no flight identity. A transponder repeats it about
   every 0.8 s while the state is set and sends none when it is cleared, so the session holds the newest message of an
   address for `ADSB_EMERGENCY_HOLD_NS`, 30 s (ours: over 35 intervals, so lost messages do not clear it, and a cleared
   state is gone in half a minute), and a message that states none ends it at once. One entry for each address, at
   most one for each track the session can hold; a status past that room, after the lapsed ones are dropped, is
   counted and not kept.

**How the two combine (ours).** Either raises the emergency; when both state one and differ the higher stands
(hijack over general over radio failure over lost link, the order the tracker already keeps for a conflict of codes).
Reason: the two are independent evidence of one fact, so one can never lower what the other states, and a
transponder showing no emergency code while the aircraft reports one (or the reverse) is the case the second source
is for. Every source that states one is named in the alert (`AlertRecord::state`, `EMERGENCY_SOURCE_CODE` 1,
`EMERGENCY_SOURCE_ADSB` 2). A disagreement that raises the emergency raises a new alert (the code is in the alert's
identity), which sounds as a start. The alert's words say which source stands: `EMERGENCY 7700` when the code
states what stands, `EMERGENCY ADS-B` when only the status does (it names no code to print); the status never
states 7400, which has no ADS-B value. The reference display draws the word of the code that stands beside the
symbol for an alert the status states, whatever code the aircraft squawks (`BlockEmergency`, OA-DSP-180), and the
Mode A line keeps saying what the aircraft squawks. The session's own text renderer, which draws no data block
from a frame, leaves the word of an alert only the status states to the display.

**The alert.** One for each track whose state is not none, on net 10, identified by the aircraft (`key_a`) and the
emergency's code (`key_b`), with the start of its first frame; no grade (0), no ack, required, marking the aircraft.
A change of code mid-flight is a new alert with a new start: the old one closes and its sound stops, and the new one
starts. The state per track (which emergency, from which source, since when) is the alert's `key_b`, `state` and
`start_ns`.

**Grade: none (ours).** No public source grades emergency codes, and the three alike would hide that a hijack is
not a radio failure; the net states grade 0 as the Mode C intruder net does, and the event's `kind` and the alert's
`key_b` tell a display which it is, for a sound that differs.

**Stop and acknowledgment (ours).** JO 7110.65BB says nothing of a sound or of its acknowledgment for these codes.
The engine's rule has two ways to stop, both ours. The sound stops, reason alert closed, when the code (and the
status) leaves the emergency value or the track is lost. A controller can also acknowledge the alert of one aircraft:
`AlertControlRequest::EmergencyAcknowledge { addr, code }` goes through the audited alert-control path of OA-CA-060
(the principal and role checked, the audit record appended before the acknowledgment takes effect, a refusal audited,
logged and replayed with the input log, additive request tag 8). It is refused unless that aircraft's alert for that
code is listed in the last frame, and once for an aircraft. It silences the sound only: the next frame lists the same
alert (same start) with `ack` acknowledged and its words, and the sound stops once, reason acknowledged. The
acknowledgment lives in the session's inhibit table beside the pair, group and aircraft controls
(`oa_net_state::inhibit::emergency_ack_create`, at most `EMERGENCY_ACK_CAP`, 16, the number of group controls the table holds,
and more than a position's emergencies at one time), has no end time, and ends when its alert does (the code left the value, or the track dropped; an end the
sweep finds is put on the audit chain under the principal that made it, dated at the frame). So the aircraft under a
new code is a new alert that sounds again, and a track that returns later is not silenced. Its events in the table's log say what
they are about, the emergency code (`Subject::EmergencyCode`), and not a net: the emergency alert is not one of the
four nets of `NetId`, and a reader that counts or shows events by net never sees one as a conflict alert's. It is entered at a display by entry kind 56 (aircraft and code), typed `EMERGENCY_ACK`, and the
session reads it into the same request.

**MSAW (JO 7110.65BB 5-2-3c).** A VFR aircraft that leaves 7700 must keep MSAW processing. The engine's MSAW cannot
drop an aircraft for a code: `oa_msaw::MsawTrack` (the whole of what the terrain net is given of a track) has no
beacon code field, and the adaptation's list of VFR codes (`vfr_beacon_code`) is parsed and read by nothing. A track
squawking an emergency code stays in MSAW, and one that leaves it changes nothing there.

## When a sound starts, continues, rises and stops

An event is stated for an alert that sounds. A frame lists the sounds that are due now (a start, a sound that
continues, or one raised to a higher grade) and the sounds that stop in that frame, once.

- **Start.** The first frame in which the alert is listed with `ack` unacknowledged and, for a pair, its pair is
  not diverging. The event's `start_ns` is that frame's time; it keeps that value in every frame the sound
  goes on in.
- **Continuing.** The same alert, still due. The display keeps no state: the frame says what is due now.
- **Raised.** The same alert at a higher grade than the sound had in the frame before (a conflict alert's grade
  never falls while it is open, OA-CA-074).
- **Stop, acknowledged.** The first frame in which the alert is listed acknowledged (`ack` of 1, 2 or 3). This is
  the controller's act, entered through the entry path below.
- **Stop, alert closed.** The first frame in which the alert is no longer listed: it ended by the hysteresis of
  OA-CA-076, or the session no longer presents it. When the alert is still listed as suppressed the reason is
  acknowledged.
- **Stop, diverging.** The first frame in which a pair that was sounding is diverging.
- A stop is stated once. The next frame says nothing of the sound, though the alert may still be listed.
- When the alert comes back (a suppression that expires) it is the same alert with the same start; its sound
  starts again, in that frame, with a new `start_ns`.
- **Said again.** After a take-over or a restart, a sound that came due in a cutoff the displays may not have had is
  stated as due again, diverging or not, while its alert is listed unacknowledged (OA-REG-139). It keeps the alert's
  identity and its `start_ns`, so a display that had it knows it and does not begin it again.

## The grade

An event states the grade of its alert as the alert list does:

| Alert | Grade | Meaning |
|---|---|---|
| Conflict alert | 1, 2, 3 | Advisory, caution, warning: `oa_ca::grade::Grade` (OA-CA-074, row w2-72) |
| Terrain | 2, 3 | Caution; warning or protection loss |
| Mode C intruder | 0 | A net without grades |

A display may sound the grades alike or differently. The engine does not ask for either.

## Diverging

The existing test is `oa_ca::grade::pair_diverging` (OA-CA-075, first written for the measurement of alert
load). It was horizontal only and called a pair on one velocity diverging. It is rewritten (OA-CA-083):

A pair is **diverging** when both of these hold, each on the straight lines the alert predicts, now:

1. **Horizontally opening.** The distance between the two is growing: their relative speed is at least
   `STATIONARY_SPEED_MPS` and the closest approach is behind them. A pair on one velocity keeps its distance and is
   not opening.
2. **Vertically not closing.** With both altitudes known, the higher aircraft is not descending relative to the
   lower, and the lower is not climbing relative to the higher, faster than a level rate. An altitude not known
   on either aircraft leaves the vertical out (as the conflict alert does). An altitude known with a vertical
   rate that is not stated cannot rule a closing out, so the pair is not diverging.

A pair is judged on the positions, altitudes and rates of the frame and on the engine's own forecast of the frame's
time for the velocities, which the alerts read; for a coasting track that is not the velocity the frame states
(OA-TRK-493). A turn that brings the pair together ends the diverging in the frame whose rows show it. A velocity not stated on either aircraft says nothing of the motion, so the pair is not
diverging and the sound stands. A terrain alert has no pair and is never diverging.

The rule is written for a sound, not for the alert: a diverging pair keeps its alert and its grade (the lists are
unchanged); only the sound is withheld.

The kit writes the same rule on a frame's own data, with a dead band, because it cannot link the engine. A pair
too near the line of the rule to call from the rounded wire values (a relative speed along the line of sight
under 0.01 m/s) is left out of every check; the test `the_kits_rule_for_a_diverging_pair_is_the_engines` holds
the two to one another over 2,400 pairs. A pair with a track whose newest report is over 1.5 s old is
left out too, since the velocity the frame states of it may not be the one the engine read; the kit therefore does not
catch an engine that sounds, or keeps quiet, wrongly for such a pair.

## How the controller acknowledges: the entries that exist

One entry is added for the emergency net (kind 56, below); the rest are those that were. The controller's act is an entry of the console that goes through the existing path,
`SessionRunner::request` as an operator entry request (OAER), is audited, and is replayed with the rest:

| Entry | OAER kind | Audit | Effect on the sound |
|---|---|---|---|
| Suppress the alerts of an aircraft's pairs (`CA_SUPPRESS`) | 40 | `Action::AlertAcknowledge` | The pair's conflict alert is listed as `ACK_SUPPRESSED` (2) for the length of the suppression; its sound stops, acknowledged. When the suppression ends the alert is listed unacknowledged and its sound starts again. |
| Suppress a Mode C intruder alert (`CA_SUPPRESS` naming the intruder's address with the selected flight) | 40 | `Action::AlertAcknowledge` | The alert is listed as `ACK_SUPPRESSED` (2) for the length of the suppression (OA-CA-085); its sound stops, acknowledged. It ends when the pair parts or a track is lost; a later alert between the two is a new instance and sounds. |
| Inhibit terrain alerts for an aircraft (`TERRAIN_INHIBIT_AIRCRAFT`) | 53 | audited as an alert control | The aircraft's terrain alerts are listed as `ACK_ACKNOWLEDGED` (1) (OA-MSAW-208); the sound stops, acknowledged. |
| Acknowledge an aircraft's emergency alert (`EMERGENCY_ACK <principal> <role> <aircraft> <code> <reason>`) | 56 | audited as an alert control | The alert is listed as `ACK_ACKNOWLEDGED` (1) with its words and start; the sound stops, acknowledged, and stays stopped while the code stands. A new code on the aircraft sounds again. |
| Inhibit a group or an area of conflict alerts, a terrain volume or the terrain function (`CA_GROUP`, `CA_INHIBIT`, `TERRAIN_INHIBIT`, `TERRAIN_INHIBIT_ALL`) | 50, 51, 52, 54 | audited as an alert control | The alerts the inhibit covers are listed as suppressed, or no longer listed; the stop says which: acknowledged when the alert is still listed acknowledged, alert closed when it is not listed. |

The reason on a stop follows the frame and not the entry: a listed alert whose `ack` is not unacknowledged stops
acknowledged, and one that is gone stops closed.

JO 7110.65BB 5-14-6c (STARS) and 5-13-1c (ERAM) say the suppress function may be used to suppress the display of
a specific CA/MCI alert, and that the computer entry of a message suppressing a CA/MCI alert constitutes
acknowledgment for the alert (5-14-6c.3; 5-13-1c.2). `CA_SUPPRESS` therefore names a Mode C intruder alert as it
names a conflict alert: the selected flight and the address of the other aircraft, which for an intruder alert is
an aircraft with no flight. The same entry, the same audit (`AlertAcknowledge`) and the same replay serve both.

- **Which alert.** The pair is looked for among the conflict alerts shown and then the intruder alerts open. A pair
  with a conflict alert shown is the conflict alert's; a pair with only an intruder alert is the intruder alert's.
  A suppression covers the one alert instance it was made for (the pair and the alert's start), as for a conflict
  alert, and not a later alert between the same two aircraft.
- **Ownership.** 5-14-6c.4 and 5-13-1c.3: the alert may not be suppressed or inhibited at or for another control
  position without coordination. Read as: an intruder alert is suppressed only by a position that owns the flight
  of one of its two aircraft (the flight's owner is stated, not in doubt, and is the entering position's unit, and
  one claimant decides the address, OA-REG-002). The entry for a pair neither of whose flights the position owns is
  refused, unaudited, with the reason, as the other refusals made before a command is logged are. The conflict
  alert's entry has no ownership check today (it takes any flight bound in the view) and is unchanged; this is the
  reading of c.4 for the intruder alert, whose aircraft is not a flight to select.
- **End.** The suppression ends when the pair parts (the intruder alert closes) or a track is lost, the next frame,
  with the reason recorded on the audit chain as for a conflict alert, or when its window ends.
- **Display.** The alert stays listed as suppressed (`ACK_SUPPRESSED`); its sound stops, reason acknowledged. The
  connector and the marks the scope draws for the pair are not changed by the suppression (the order speaks of the
  display of the alert; no row asks for the connector to go).

## Where each rule is tested

- The engine's decision: `tools/oa-regional-session/src/aural_events.rs` and its tests; the pair suppression
  end to end in `runtime/transaction_tests/alert_control_tests.rs`.
- The diverging test: `crates/oa-ca/tests/grade.rs`.
- The wire: `crates/oa-display-interface/tests/golden.rs` (the vector `aural_events`) and `codec.rs`.
- The kit: `crates/oa-display-kit/tests/kit.rs`; the recorded scenarios `aural_conflict`, `aural_diverging`,
  `aural_intruder_suppressed` and `aural_terrain_and_intruder` in `docs/interface/vectors/kit/`, re-recorded with `oa-display-kit-record`.
- The reference display: `crates/oa-reference-display/tests/report.rs` (what it shows of each sounding event).
