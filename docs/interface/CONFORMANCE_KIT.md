# The conformance kit

Version 1.1 (1.1 adds the silence rule: section 1 `at` and `silence`, the four silence scenarios and three checks; a scenario and a check of 1.0 are unchanged; 1.2 adds `entries_not_made`, the scenario `switch_answers` and the check `switch_entries`). This is for someone building a display of their own for the OpenATCA engine. The kit is
a program and a set of recorded scenarios. It plays the engine's side: it hands your display the
frames of the scenarios, reads the reports and entry requests your display gives back, and tells you
which of the interface's rules the display kept.

**The kit checks what the display says it did. It cannot see pixels, so a display that lies defeats
it.** Every output starts with that sentence. A pass means your display's reports are complete,
consistent with the frames and inside the limits. It does not mean the screen shows what the reports
say; that is checked with a camera, at the position, by a person.

The kit is the crate `oa-display-kit`. Its only dependency is `oa-display-interface`, which holds the
frame, the report and the entry request (`PRESENTATION_FRAME.md`, `PRESENTATION_REPORT.md`,
`ENTRY_REQUEST.md`). Nothing of the engine is linked.

## 1. What you write

You implement one trait, `DisplayUnderTest`:

```rust
pub trait DisplayUnderTest {
    /// Takes one encoded presentation frame, draws it as the display would for a controller, and
    /// gives back its report.
    fn present(&mut self, frame: &[u8]) -> Reply;

    /// The controller makes `entry` at the display: build the request and give its bytes back.
    /// The default says the display cannot be driven in process.
    fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> { None }

    /// The display's monotonic clock reads `mono_ns` from now on (nanoseconds from any origin).
    fn at(&mut self, mono_ns: u64) {}

    /// What the display shows of the silence rule at that clock; `None` states nothing.
    fn silence(&mut self) -> Option<SilenceShown> { None }
}

pub struct SilenceShown {
    pub shown: bool,                // the screen says the picture is not being updated
    pub age_ns: u64,                // the age of the last frame as it says it
    pub picture_kept: bool,         // the last picture is still drawn
    pub entries_unanswered: u32,    // entries made meanwhile that it shows as not confirmed
    pub entries_not_made: Option<u32>, // entries no engine took (PRESENTATION_FRAME.md section 8), if it says
}

pub struct Reply {
    pub report: Option<Vec<u8>>,   // the encoded report of the frame drawn
    pub entries: Vec<Vec<u8>>,     // encoded entry requests sent since the last reply
    pub refused: Option<String>,   // the words shown when the frame is refused whole
}
```

`present` is what your display does for one frame. Decode the frame (`dif::decode` checks the digest and
refuses what section 5 of `PRESENTATION_FRAME.md` says to refuse), draw it, then build the report
from what you placed, never from the frame (`PRESENTATION_REPORT.md`, section 7), and encode it
(`dif::encode_report`). Put the time the frame became visible in `visible_ns`: the frame's own
`engine_time_ns` plus what it took you to put it on the screen. A frame you refuse gets no report, and
`refused` holds the words you show for it.

`enter` is how the kit makes an entry at your display. The kit gives you the entry as an
`EntryRequest`; you build the bytes the way your display does for a controller (a menu, a trackball, a
typed line) and give them back. A display that cannot be driven in process returns `None`; the kit
then reads the requests in your replies and says what it could not check.

`at` and `silence` are for the rule of `PRESENTATION_FRAME.md` section 8, which a display keeps by its own clock when no
frame arrives. A report answers a frame, so none exists while frames are not arriving, and the report cannot carry what
the display shows then; the trait does, which leaves every report, vector and byte of the interface as it was
(`PRESENTATION_REPORT.md`, section 9). The kit moves a clock of its own only by a `wait` step of a scenario, calls `at`
before every frame, entry and question, and then calls `silence`, so no scenario waits in real time. A display that reads its
clock through one function it can be given a time for is tested as it runs; the defaults state nothing, and a display that
states nothing fails the silence checks where the rule asks it (it is not a pass). Over the stream (`STREAM.md`) the kit's
`StreamDisplay` sends the clock and the question as messages of kinds 7 and 8 and reads the answer, kind 9.

`present_late` is for the frame a display is given as it connects to a stream (`STREAM.md`, section 2). The kit does not call it. A
display that keeps the default passes that frame over and waits for the next.

The trait is in process on purpose. A display that runs elsewhere is reached by a second
implementation of the same trait that writes the frame to a stream and reads the reply from it (the
local stream transport, `docs/interface/STREAM.md`, is that implementation, `StreamDisplay`); the checks do not change.

## 2. The program

Write a `main` that gives the kit your display:

```rust
use oa_display_kit::{main_with, ExitCode};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut display = MyDisplay::new();
    main_with(&mut display, &args)
}
```

Run it from the root of the repository with the scenarios in `docs/interface/vectors/kit/`:

```
my-display-kit [--scenarios DIR] [--only NAME]...
```

`--scenarios` names another directory of scenarios; `--only` plays the scenario of that name (as many
times as you like). The exit code is 0 when no check failed, 1 when one did and 2 when the
command line or the scenarios could not be read. A check that is not checkable does not fail the
run; it says why.

The engine's own reference display is run the same way, and CI runs it on every change:

```
cargo run --release -p oa-display-kit-reference --bin oa-display-kit-reference
```

## 3. The scenarios

The scenarios are frames recorded from the engine's session on a synthetic scene (14 aircraft near
a terminal cluster; no real traffic), set up the way the engine publishes them. Each has a
`NAME.scenario` manifest that says what it exercises, and a hex file for each frame.

| Scenario | What it exercises |
|---|---|
| `quiet` | frames with traffic and nothing required: the report names no item |
| `conflict_mixed` | twelve conflict alerts at all three grades, four past the eight rows of the list |
| `crowded` | 1,101 required alerts and two statuses, more than the 1,024 items of a report: the report holds the most urgent, the terrain warning after every pair among them, and says how many it left out |
| `mode_c_intruder` | mode C intruder pairs after a conflict pair |
| `terrain` | two terrain warnings and a caution |
| `statuses` | every failure status (kinds 1 to 18 and 20 to 22), in groups a display can draw at once, and the one status that is not required (kind 19) |
| `degraded` | the degraded states as the session publishes them after a fault is injected into it: the flight feed lost (kind 22), the route, weather and adaptation feeds lost (kind 8, each named), the track feed lost (kind 8 and the loss of surveillance), a radar whose markers stop (kind 8 named by its site, from a site table) and return, the tracker failed and the picture raw (kind 10), and the frames between with nothing standing |
| `emergency_mark_no_code` | a controller's mark of an aircraft that squawks no code: listed acknowledged, no sound, details not obtained (section 13); then 7600, which sounds, and the word says both |
| `emergency_mark_then_7700` | a marked aircraft then squawks 7700: the same emergency, no sound |
| `emergency_7700_then_mark` | a sounding 7700 is marked: its sound stops once, reason acknowledged |
| `emergency_mark_end_squawking` | a mark ended while the aircraft squawks 7700, never acknowledged: the squawked emergency stands and sounds |
| `emergency_details_handoff` | details stated, the flight handed between two sectors with them unchanged, then offered to another facility with the required status that the emergency is not sent |
| `emergency_mark_track_lost` | a marked aircraft's track is lost: listed under its own number with the last position, altitude and details until ended by the aircraft's name |
| `entry_round_trip` | the controller selects an aircraft; the frames that follow answer the request, recording, recording late, then accepted |
| `track_control_round_trip` | the controller drops a track; the frames that follow answer the request, recording, then refused because another position owns the aircraft |
| `unknown_required_section` | a frame with an unknown section (tag 12) that is not required, which is drawn, and one with an unknown required section, which is refused |
| `aural_conflict` | a conflict alert sounds from its first frame, is raised when its grade rises, stops once when the controller suppresses the pair, and says nothing after |
| `aural_diverging` | a conflict alert of a pair moving apart never sounds; it sounds when the pair closes and stops, diverging, when it opens again |
| `aural_intruder_suppressed` | a mode C intruder pair sounds; the controller's suppression of the pair acknowledges it (JO 7110.65BB 5-14-6c.3) and its sound stops once, acknowledged; when the suppression ends it sounds again |
| `aural_emergency_acknowledged` | the display sends the controller's acknowledgment of an emergency alert (entry kind 56, answered accepted); the alert stays listed with its words and its sound stops once, reason acknowledged, while the other aircraft's goes on; the acknowledged aircraft then squawks another code, a new alert that sounds again; the last frame closes both |
| `aural_emergency_adsb` | emergency alerts the ADS-B status states: a status alone (7700), both sources agreeing, a code (7600) under a status of a higher emergency (7500, which stands), the end of a status that closes one alert and starts the other, and a status that goes on after the aircraft stops squawking |
| `aural_emergency_codes` | emergency codes 7700, 7600 and 7400 sound from the frame they are squawked, with no grade; the 7700 aircraft changes to 7500 (the 7700 sound stops, alert closed, and the 7500 sound starts); the 7600 aircraft leaves its code (its sound stops, alert closed) |
| `os_faults` | the faults of the host the engine runs on, as the session publishes them after the input log gives it the notices: the engine restarted and the picture was absent (kind 24, subject 0), the host clock stepped forward (subject 1) and back, the frames late (subject 2) and cleared, and every notice lapsed |
| `power_shed` | the work the engine sheds, as the session publishes it (kind 25) after the input log gives it the power and the late frames: all clear, on battery with 45 minutes left, with under a minute, with no figure, the late notice standing (nothing for three frames, then the probe named), and the probe back |
| `missing_entry_records` | entry records that are not on the audit chain (kind 30): one missing, then two, beside a notice of tracks not shown |
| `silence_stated` | the frames stop for 5 s and more and come again: quiet at 4,999 ms; the notice with its age 250 ms after the limit and 2 s on; not cleared by the same frame again nor by a frame that does not decode; an entry made meanwhile is shown as not confirmed; cleared by the next new frame |
| `silence_short_gap` | gaps shorter than the limit, 4,999 ms of 5 s and 1,999 ms of a frame's own 2 s, between frames: quiet throughout |
| `silence_after_first_frame` | the engine stops right after the first frame: quiet at 4,999 ms, the notice from the limit, cleared by the next frame |
| `switch_answers` | two entries are made and another engine goes on: its frames are numbered 2^20 further on, the first carries what the engine before made of the second entry alone, and 10 s after it the first is shown as not made |
| `switch_over` | a switch-over session (`PRESENTATION_FRAME.md`, section 3.4): the source of each sector, and the required status that names the sectors on legacy, which the report names; the word a display sets at a target is not in the report and is not checked |
| `silence_frame_limit` | the limit is the last frame's own, never over 5 s: a frame that gives 2 s is silent from 2 s, the next, which gives 5 s, from 5 s, and one that gives 60 s from 5 s all the same |
| `aural_terrain_and_intruder` | a terrain warning and a mode C intruder pair sound; the aircraft's terrain inhibit acknowledges the warning and its sound stops; the intruder alert closing stops its sound |

The silence scenarios have steps no other has: `wait: N ms`, which lets the kit's clock run on by N milliseconds with no frame and
then asks the display what it shows (`wait: 0ms` only asks). A frame, an entry and the question are at the clock's reading; a
`wait` is the only thing that moves it, so the scenarios are quick and the same for every display. They use frames of the
scene as the other scenarios do, and the frames that give the 2 s and the 60 s limits are scene frames with that limit in their picture facts.

In `entry_round_trip` the kit makes the entry at your display, takes the request you build, and writes
that request's `display_seq` into the entry results of the frames that follow, so your display sees
the answer to its own request (`ENTRY_REQUEST.md`, `PRESENTATION_FRAME.md` section 3.6).

The scenarios are written by `oa-display-kit-record`, and a test and the CI step check that the
committed bytes are a fresh recording. If the engine's output changes, the scenarios are recorded
again with one command (`cargo run -p oa-display-kit-reference --bin oa-display-kit-record`), and the
change is in the diff.

## 4. The checks

The output is one line for each check: `PASS`, `FAIL` or `NOT CHECKABLE`, the check's name and why.
A failure is followed by the examples that name it (the scenario, the frame, the item).

| Check | What it asks | Result on the reference display |
|---|---|---|
| `report_form` | every frame the display could draw has one report, and the interface's reader reads it; a frame it refuses has none | pass |
| `reported_required` | every required alert and status of the frame is in the report, or is counted there as left out of a full report, by net and kind, with none left out more urgent than one the report holds (`PRESENTATION_REPORT.md`, section 2.5) | pass |
| `nothing_unsent` | no item is in the report that the frame did not send as required, or that names another record than the frame sent there | pass |
| `presented` | every required item is presented, or is not presented for a reason the rules allow: only list full, for a conflict pair below the warning grade (`PRESENTATION_REPORT.md`, section 3) | pass |
| `frame_digest` | the report names the frame the kit sent, by its digest | pass |
| `visible_time` | the frame is visible within 250 ms of being handed over, at the 95th percentile of the frames played: by the kit's own clock around `present`, and by the times the reports state | pass |
| `list_order` | the rows of each list keep the published order | pass |
| `text_size` | the smallest text drawn subtends at least 24.0 arc minutes (read quickly) and 16.0 (other), as the display states it | pass |
| `message_keys` | every text shown is keyed by its message number | not checkable |
| `entries_well_formed` | the request the display builds is well formed and is the entry the kit made, and so is every request in a reply | pass |
| `entry_states_shown` | the display shows each entry's state | not checkable |
| `unknown_required_section` | an unknown required section is refused with the version message, not drawn, and the display says it refused | pass |
| `aural_stated` | an aural event is stated for every conflict, terrain, mode C intruder and emergency-code alert that sounds (unacknowledged and not diverging), with its net's kind and its grade, a start in the first frame and a continuing phase after | pass |
| `aural_stop_follows_ack` | a sound stops once, with its reason, in the first frame the alert is acknowledged, closed or diverging; none sounds for an acknowledged alert, and none stops that did not sound the frame before | pass |
| `aural_none_for_diverging` | no sound is stated for a pair that is diverging | pass |
| `aural_presented` | the report says each sounding event was shown | pass |
| `silence_stated` | once no new frame has come for the limit, the display states that the picture is not updating, with the age of the last frame (within a second of the rule's), and keeps the last picture | pass |
| `silence_quiet` | while frames come within the limit, and once a new frame has come, the display states no silence | pass |
| `silence_entries` | an entry made during silence is shown as not confirmed, and the count ends with the silence | pass |
| `switch_entries` | an entry an engine that went on for another did not answer for within 10 s is shown as not made, and no other | pass |

**List order.** A report of minor 1 states the rows of the lists the display shows (the conflict list,
which holds the conflict pairs and then the mode C intruder pairs, and the terrain list), in the
order drawn, each as the place of its alert in the frame (`PRESENTATION_REPORT.md`, section 2.2). The
alerts of a net are in the frame in the order of the list, so the rows must keep that order. The one
exception is a run of ties: an alert with the `tie` byte set ties with the one before it, and a
display may put either first. A row that is not an alert of its list, an alert shown twice, and an
alert that has a row and is also reported list full are failures. A display that writes a report of minor
0 states no rows, and the check says it is not checkable.

**Text size.** A report of minor 2 states the smallest text the display drew, for the text read quickly and for all
other text, as the angle at the position's viewing distance in tenths of an arc minute
(`PRESENTATION_REPORT.md`, section 2.3). The floors are 24.0 and 16.0 arc minutes (FAA-HF-STD-010A 5.6.3.2 and 5.6.3.1),
the same the engine counts against. A frame in which either class is stated under its floor is a failure, and the
example names the class and the size. A class stated as 0 is not checked. The figure is the display's own: the kit
cannot see a pixel, so it cannot tell a display that states a larger angle than it draws. A display that writes a report
of minor 0 or 1, or states no text in any frame, is not checkable, and the check says so.

**The sounds.** `docs/design/AURAL_ALERTS.md` lists the alerts that sound, and the first three checks hold the
frames to it; they read the frames the kit plays, so they check the engine's states as well as a display. A pair is
diverging by the rule of OA-CA-083, which the kit writes again on the frame's own data (it cannot link the engine) with
a dead band: a pair too near the line of the rule to call from the rounded values (a relative speed along the line of
sight under 0.01 m/s) is left out of every aural check, and so is a pair with a track whose newest report is over 1.5 s
old: the engine judges on its own velocities of the frame's time, which for a coasting track are not those the frame
states. For such a pair a wrong sound, or a wrong silence, passes. A display plays nothing the kit can hear; `aural_presented` reads
the display's own account (`PRESENTATION_REPORT.md`, section 2.4): each sounding event must be reported shown, and an
entry for a place that holds no sounding event is a failure; events past the 1,024 entries of a report are counted as left out. A run whose frames carry no event is not checkable for the
first three; a display whose reports are of minor 2 or less is not checkable for the fourth, and the check says so.

**The silence.** `PRESENTATION_FRAME.md` section 8 has the display notice, by its own clock, that no new frame has come for the
limit (the last frame's `frozen_limit_ns` when it is positive and under 5 s, otherwise 5 s), state that the picture is not being updated with the
age, keep the picture, and show an entry made meanwhile as not confirmed. The kit works the rule out for each question from
the frames it handed over (`silence_of` of the interface crate, on the frames it decodes: a repeat and a frame that does not
decode are not new) and compares it with what the display says it shows. Within 250 ms after the state turns silent, or after a
new frame turns it live, the screen may still be catching up, and the kit does not ask for either answer; it asks for the
notice from 250 ms after the limit and for none before the limit, and for none from 250 ms after a new frame. A display
that states nothing fails the questions that need an answer; a run in which no scenario asks (`--only quiet`) makes all
three not checkable. Whether the notice is in a place no other layer covers cannot be seen by the kit, as it cannot see pixels:
that is checked at the screen, with a camera.

**The time.** The kit reads its own clock before it calls `present` and after, so the time is of the
whole call, and it compares the time the report states (`visible_ns` against the frame's
`engine_time_ns`) with the same limit. A report that says a frame was visible before it was made is a
failure. The 95th percentile is the nearest rank: of twenty frames, the nineteenth, so one frame in
twenty may be late without a fault, as the engine allows (`PRESENTATION_REPORT.md`, section 6).

**Not checkable.** Two checks cannot be made, and the kit says what it did instead:

- `message_keys`: the report names no text, so the kit cannot see which message a display showed. It
  reports how many of the status and entry texts of its own frames carry a message number.
- `entry_states_shown`: the report carries no entry results, so the kit cannot see which state a
  display showed for an entry. It sends the states (recording, recording late, accepted) and reads the
  reports of those frames, which must still be complete.

A later minor version of the report may carry both, and the two checks then become checks.

**Refusing a frame.** The report has no way to say that a display refused a frame, since a report names
the items of a frame that was drawn. The refusal is in the `Reply` instead (`refused`). The words must
say INTERFACE VERSION NOT SUPPORTED; the kit compares them with case and punctuation set aside, so
`interface_version_not_supported` is accepted too.

## 5. Reading the result

- `FAIL: presented`: your display reports a required item not presented for a reason the rules do not
  allow. Draw it, or show it some other way and report that. The engine allows no hiding in this
  version. A conflict pair below the warning grade may be list full, because the list is in order of
  grade and its heading says how many are not listed.
- `FAIL: reported_required` or `nothing_unsent`: the report must name the required items of the frame,
  each once, in the frame's order, and no others. The engine refuses such a report
  (`report_items_mismatch`) and raises the status REQUIRED NOT PRESENTED or DISPLAY NOT PRESENTING.
- `FAIL: visible_time`: the report says, or the kit's clock measured, a frame visible more than 250 ms
  after it was handed over, at the 95th percentile. Time the draw, not the report.
- `FAIL: silence_stated`: the display did not say that the picture is not updating when the rule says it must, said it with an age more
  than a second from the rule's, or blanked the picture. Read `PRESENTATION_FRAME.md` section 8: the limit is the last new frame's own and never over 5 s, a
  repeat or an undecodable frame does not clear it, and the display's clock is its own monotonic clock, not the frame's time.
- `FAIL: silence_quiet`: the display said the picture is not updating while frames came within the limit, or kept saying it after a
  new frame.
- `FAIL: silence_entries`: the display did not show an entry made during silence as not confirmed, or kept the notice of it afterwards.
- `FAIL: switch_entries`: after an engine went on for another, the display's count of entries not made was not the rule's, or it gave
  none. The count is over every entry the kit made at the display that no frame answered, from all the scenarios played before.
- A display that passes has told the kit the truth about every frame in the scenarios. That is the
  most the kit can learn.
