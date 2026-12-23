# Training mode

The session's training mode (row w6-09): a session is live or in training, chosen at the start, with simulated traffic
and simulated answers from pilots and a neighbouring position, on the real display, kept apart from live traffic by a
check that refuses a live input, an output to a live consumer and a live node-network link while in training, and a
simulated input while live. Design: `docs/design/TRAINING.md`. The display's own lines are OA-DSP-193 to OA-DSP-196 in
`display.md`, and the session's in OA-REG-125 to OA-REG-130 in `regional-session.md`.

**Source for the whole family.** The FAA names training lessons on the STARS keyboard and the Tower Display Workstation
(FAA JO 3120.4S, appendix D, as `docs/DEMO_FIDELITY.md` row STARS-01 records) and says that the exact operator workflow
is not in that order. No public FAA document gives the interface of a training mode, what it shows or how it is kept
from live traffic. The design is therefore ours, and each requirement below says which part. The simulated pilot is the
demo's (OA-DEMO-008; its parameters are listed in `crates/oa-pilot-sim` with their sources, 14 CFR 91.117(a) for the
250 kt limit below 10,000 ft and the FAA AIM for the standard-rate turn, the rest marked as demo assumptions).

**Hazard.** HZ-DISPLAY-004 (the engine's published statuses): a controller takes simulated traffic for live, or a
live session shows traffic that is simulated. The requirements that hold it down are OA-TRN-001, 004 to 008 and 016,
OA-REG-125 to 127 and OA-DSP-193 and 194; the others are non-safety and say why in the hazard log. No hazard was added:
the log is at its 32 and HZ-DISPLAY-004 names the status of each state the engine detects.

## Mode

- **OA-TRN-001** A session is live or in training. The mode is chosen once, at the start: `--training FILE` makes the
  session a training session and nothing else does. The runtime takes the mode from the first record of the input log
  (`Training`, tag 50, a setup record), before its first cutoff; a second choice, or a choice after the first cutoff,
  is refused with `session mode cannot change while running; end the session and start another` and the mode stands.
  A session that is not given the choice is live, as it always was. The record is valid only as the first record of a
  log: every reader of a log refuses one that has it anywhere else (`a training record is not the first record of the
  log; the log is refused`), at replay, resume, spare rebuild, bundle export, verify and import, and recovery does not
  cut it off as a torn end. A log that begins with it replays as training and is never resumed, followed by a spare,
  exported, verified or imported as a live run.
  - **Source.** Ours (no public FAA interface).
  - **Our own choice.** The mode is a record of the log, not a flag of the shell, so a replay of the log is in the same
    mode as the run and a log cannot be read in the other.
  - **Residual risk.** The mode is chosen by the technician's command line; a wrong command line starts the wrong
    mode, and the TRAINING word on the scope (OA-TRN-004) is the controller's check. A log whose training record was
    removed, and its chain of digests made again, cannot be told from a live log; the file's custody is the
    technician's.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `src/training_tests.rs` (`a_session_is_live_until_a_mode_is_chosen_and_the_mode_is_chosen_once`,
    `a_mode_is_not_chosen_once_the_first_cutoff_was_taken`, `the_words_of_the_two_modes_are_the_ones_the_manifest_states`,
    `a_training_record_that_is_not_first_refuses_the_log_at_replay_resume_and_export`,
    `the_log_of_a_training_run_is_not_resumed_as_a_live_run_and_nothing_is_written_beside_it`),
    `src/bundle_tests.rs` (`a_training_log_is_not_verified_replayed_or_exported_out_of_place`),
    `tests/operator_training.rs`.

## Traffic

- **OA-TRN-002** The traffic of a training session comes from the simulator in `training.rs` and from nowhere else: a
  scenario file of at most 16 KiB (`OA-TRAINING<TAB>1`, then one `AIRCRAFT` line for each aircraft) gives each aircraft
  its callsign, address, position, altitude, speed, heading and the position (1 or 2) that holds it. Each is flown by the
  demo's pilot model, `oa-pilot-sim`, and reported as a position report of a stated accuracy with no noise. The simulator
  is not `oa-sensorsim`: that crate is a measurement tool, and no product program may link one.
  - **Source.** Ours. The pilot model's parameters are cited at `crates/oa-pilot-sim`.
  - **Our own choice.** Noise-free reports of a stated accuracy (10 m horizontal, 2 m vertical, as the session's
    synthetic recordings): a training run shows the aircraft where the pilot flew them.
  - **Residual risk.** Traffic with no noise and no radar coverage does not train a controller for the faults of a
    real feed; the scenario is for the entries, not the surveillance.
  - **Tests.** `src/training_tests.rs` (`a_scenario_is_a_header_and_its_aircraft_with_comments_and_blank_lines_skipped`),
    `tests/operator_training.rs`.

- **OA-TRN-003** The simulator makes one cutoff for each console step (`NEXT`): the first at 1 s, each later one a second
  after the one before, never by its own clock. Every number it makes is a function of the scenario and the entries
  given to it, so a training run replays from its input log to the same frames. The first cutoff gives each flight its
  plan, address, assigned altitude, owner and identity; each cutoff reports every aircraft.
  - **Source.** Ours.
  - **Residual risk.** No pacing of its own: a training run advances only when the controller steps it.
  - **Tests.** `src/training_tests.rs` (`the_first_cutoff_is_at_one_second_gives_the_flights_their_rows_and_each_later_one_a_second_more`,
    `the_traffic_is_a_function_of_the_scenario_and_the_entries_given`, `a_velocity_is_east_and_north_in_millimetres_a_second`).

- **OA-TRN-004** Every frame of a training session carries one status of kind 26 (`STATUS_TRAINING`), required, with the
  text `TRAINING` (message 763), and it is the first status of the frame. A live session writes none, so its frames are
  the bytes they always were.
  - **Source.** Ours.
  The first banner line holds the word whole at the smallest scope the engine accepts.
  - **Residual risk.** A display that does not draw the status is told so by its report (OA-DSP-194) and the engine
    counts a required status not presented and says so on the next frame; a display that sends no report is not helped
    by this. The interface says a display shows the text of a kind it does not know, and the reference display draws the
    engine's text of one on the banner; a reference display built before it did so shows no TRAINING word. The line takes
    one row of the banner, so a banner that is already full shows one state fewer and counts it in its "more states"
    line (never silent); training is not an operational position, so that is the cost accepted.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `tests/operator_training.rs` (`every_frame_of_a_training_run_says_training_and_none_of_a_live_run_does`),
    `src/training_tests.rs` (`a_training_session_says_training_first_and_a_live_one_says_nothing`,
    `the_smallest_scope_the_engine_accepts_holds_the_training_word_on_the_first_banner_line`),
    `tools/oa-display-kit-reference/tests/training.rs`
    (`a_display_that_does_not_draw_the_training_status_is_counted_and_the_next_frame_says_so`).

## The check that keeps training and live traffic apart

- **OA-TRN-005** A training session refuses any live input source. `--input` with `--training` is a live source: the start
  is refused with `TRAINING REFUSES LIVE INPUT: --input FILE` (message 759), the refusal is counted, and the session
  does not start. The simulator is the only input a training session takes. `--weather` is a live source too, refused the same way
  with why: `--weather (REAL WEATHER ON SIMULATED TRAFFIC READS AS REAL)`; the runtime refuses its record in a training log.
  - **Source.** Ours.
  - **Residual risk.** The check knows what is declared to it: a new input source added to the console without a
    declaration to the check would not be refused. Each new source is added with its declaration and its test
    (OA-TRN-009 names the list).
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `src/training_tests.rs` (`training_refuses_a_live_input_with_its_reason_and_counts_it`),
    `tests/operator_training.rs` (`a_training_session_refuses_a_live_input_and_starts_nothing`),
    `src/weather_tests.rs` (`a_training_session_takes_no_weather_from_its_log_either`),
    `tests/weather_session.rs` (`a_training_session_given_weather_refuses_it_with_why_and_starts_nothing`).

- **OA-TRN-006** A training session refuses any output to a live consumer. Its own scope, files and log are its own
  output; the export of its run directory as a bundle for a consumer that takes it as live, and the preferences file
  (`--preferences`, which live sessions read and a sign-out writes), are refused with
  `TRAINING REFUSES OUTPUT TO A LIVE CONSUMER: NAME` (message 760) and counted.
  - **Source.** Ours.
  - **Residual risk.** As OA-TRN-005: an output added without its declaration is not refused.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `src/training_tests.rs` (`training_refuses_an_output_to_a_live_consumer_and_takes_its_own`),
    `src/bundle_tests.rs` (`the_log_of_a_training_run_is_not_exported_for_a_live_consumer_and_leaves_nothing`),
    `src/operator.rs` (`the_options_of_a_training_session_are_read_and_a_live_input_in_it_is_refused`).

- **OA-TRN-007** A training session refuses any live node-network link. A spare that follows the input log of a training
  run is a link to the node network and is refused with `TRAINING REFUSES A LIVE NODE LINK: NAME` (message 761) and
  counted; a live session takes it. The spare judges the log on its whole first record: a log being written whose first
    record is not yet whole is read again, for 5 s at most, and then refused with nothing rebuilt.
  - **Source.** Ours.
  - **Residual risk.** As OA-TRN-005.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `src/training_tests.rs` (`training_refuses_a_live_node_network_link_and_a_live_session_takes_it`),
    `src/spare_rebuild_tests.rs` (`a_spare_does_not_follow_a_training_log_and_says_why_and_a_live_log_is_followed`,
    `a_spare_waits_for_the_first_record_of_a_live_log_before_it_judges_it`,
    `a_spare_gives_up_on_a_live_log_whose_first_record_is_never_whole`).

- **OA-TRN-008** A live session refuses simulated input. A recording with a line that begins `SIMULATED`, anywhere in
  it (the simulator's traffic as a recording has `SIMULATED<TAB>1` second), is refused with `A LIVE SESSION REFUSES SIMULATED INPUT: --input FILE` (message 762)
  and counted, and no row of it is applied. A recording without that line is live. The refusal is in the one step every
  reader of a recording takes from its bytes to its rows (`live_recording_bytes`), before any row: the operated console,
  the headless session (the whole-file and the recorded-hour paths), the radar split of a version-2 recording and the
  evidence run of `oa-regional-session`.
  - **Source.** Ours.
  - **Our own choice.** The marker is in the recording itself, not in its name, so a copied or renamed file is still
    refused.
  - **Residual risk.** A recording made by another tool from simulated traffic, with the line removed, is live to the
    check; the file's own custody is the technician's. A new reader that parsed rows without that step would not refuse:
    a test fails on a session source file that parses rows and does not call it.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `src/training_tests.rs` (`a_live_session_refuses_a_simulated_input_with_its_reason_and_counts_it`,
    `a_recording_with_a_simulated_line_anywhere_says_so`,
    `every_reader_of_a_recording_takes_its_bytes_from_the_step_that_refuses_simulated_input`),
    `tests/operator_training.rs` (`a_live_session_refuses_a_recording_the_simulator_wrote`,
    `every_headless_reader_refuses_a_recording_with_a_simulated_line_anywhere`), `src/main.rs`
    (`the_evidence_run_refuses_a_recording_with_a_simulated_line`).

- **OA-TRN-009** Every refusal is counted by its kind (live input, live output, live node link, simulated input, a
  training word in a live session), and every refusal of a list of links is told, not the first only. The counts are
  written as a `TRAINING_REFUSALS` row of the operator journal when the session ends with any. The name in a refusal
  is printable ASCII cut at 60 characters. The counts do not wrap.
  - **Source.** Ours.
  - **Residual risk.** Refusals made by a tool before a session exists (the start options, the spare, the export) are
    counted by that tool's own guard and told on its terminal; they are not summed across the tools.
  - **Tests.** `src/training_tests.rs` (`every_refusal_of_a_list_of_links_is_told_and_counted_by_its_kind`,
    `the_name_in_a_refusal_is_printable_ascii_cut_at_sixty`, `the_counts_do_not_wrap`,
    `a_word_of_the_pilot_is_refused_by_a_live_session_by_name_and_counted`).

- **OA-TRN-010** The record of a training run is kept apart from live records: its settings and manifest say
  `mode TRAINING` (a live session says `RECORDED_REPLAY`) and `traffic SIMULATED`, the first record of its input log is
  `Training`, and its device log is named `training.oalog` and not `session.oalog`. The simulator holds its traffic in
  memory as a recording that says it is simulated (OA-TRN-008); the console writes no file of it, and the run's record
  is its input log. A tool shown such a log or manifest can tell the mode from it.
  - **Source.** Ours.
  - **Tests.** `src/training_tests.rs` (`the_head_of_a_training_log_is_told_from_the_head_of_a_live_one`,
    `the_traffic_kept_is_a_recording_that_says_it_is_simulated_and_has_every_cutoff`),
    `tests/operator_training.rs` (`a_training_run_is_recorded_apart_from_a_live_one`).

- **OA-TRN-011** A replay of a training session's input log is a training session: the `Training` record sets the mode
  before the first cutoff, and the replay gives the same frames, each with its status, and the same evidence.
  - **Source.** Ours.
  - **Tests.** `tests/operator_training.rs` (`a_training_log_replays_to_the_same_frames_in_training`).

## The simulated pilots and the neighbouring position

- **OA-TRN-012** A word of the pilot (`HEADING n`, `SPEED n`, `RESUME`, read with the demo's grammar and bounds,
  OA-DEMO-008) is told to the pilot of the selected aircraft. The pilot acts on it 5 s after it is told (the demo's
  `RESPONSE_DELAY_MS`) and reads it back at the first cutoff that reaches that time, as a line on the console row. A word
  passes the same limits as any entry (OA-REG-082): past one it is refused and counted, and the session goes on. A line
  that begins with a pilot's word and is past its bounds (`HEADING 0`, `SPEED 501`) is a pilot's word too: training
  says why it is refused, and a live session refuses and counts it as OA-TRN-016 states.
  - **Source.** The delay is a demo assumption (`crates/oa-pilot-sim`, parameter `RESPONSE_DELAY_MS`); no FAA figure
    for pilot response is cited.
  - **Our own choice.** The words, the delay and the readback line.
  - **Residual risk.** One fixed delay for every pilot and every request; a real pilot's varies.
  - **Tests.** `src/training_tests.rs` (`a_pilot_word_is_taken_by_the_pilot_of_the_aircraft_and_read_back_after_five_seconds`,
    `speed_and_resume_words_are_shown_by_name_and_an_unknown_aircraft_is_refused`,
    `the_words_of_the_pilot_are_read_with_the_demos_grammar_and_bounds`), `src/operator.rs`
    (`pilot_words_past_the_entry_limit_are_refused_and_never_end_the_session`,
    `a_pilot_word_with_the_journal_full_is_refused_and_the_session_goes_on`), `tests/operator_training.rs`
    (`a_pilot_word_past_its_bounds_is_refused_and_counted_in_a_live_session`).

- **OA-TRN-013** An assigned or interim altitude entry that the engine accepted is given to the pilot of the flight, who
  flies it 5 s after the cutoff of the frame that accepted it and reads it back. An entry that was refused, or is
  waiting for its record, is not given; one waiting is given when it is accepted. No other entry is answered by a pilot.
  - **Source.** Ours; the pilot model as OA-TRN-012.
  - **Residual risk.** Only altitude is flown from a controller's entry; a heading or a speed is the pilot's word,
    typed by the trainer, not a controller's entry.
  - **Tests.** `src/training_tests.rs` (`an_altitude_entry_is_given_to_the_pilot_who_flies_it_after_five_seconds`,
    `an_interim_altitude_is_flown_as_an_assigned_one_and_other_entries_are_not_answered`,
    `only_the_entries_a_frame_accepted_are_paired_with_their_commands`).

- **OA-TRN-014** A handoff offered to position 1 or 2 is accepted by that position 10 s after the cutoff of the frame
  that accepted the offer (`HANDOFF_ACCEPT_DELAY_MS`), as an accept entry of that position at the cutoff that reaches
  the time, and not before.
  A cancelled offer is not accepted; a second offer starts the 10 s again. An acceptance with no room in the queue waits
  for the next cutoff; one whose flight is not in the controller view is tried again until 30 s past its time and then
  said dropped (`HANDOFF NOT ACCEPTED, FLIGHT NOT IN VIEW`).
  The acceptance is not the controller's last entry: the console does not make it the one `UNDO` names, and in a training
  session the engine keeps the record of the entry before it, so `UNDO` still reverses the controller's own entry. An acceptance the controller made by hand is
  their last entry, and `UNDO` answers it as it does live (`UNDO REFUSED: HANDOFF BACK INSTEAD`), reversing nothing
  earlier.
  - **Source.** Ours; the delay is a demo assumption as OA-DEMO-009's.
  - **Residual risk.** A neighbour that always accepts; no refusal or delay of a real position is trained.
  - **Tests.** `src/training_tests.rs` (`a_handoff_offered_is_accepted_by_the_neighbour_at_exactly_ten_seconds`,
    `a_handoff_cancelled_or_not_to_a_position_is_never_accepted`, `a_second_offer_starts_the_ten_seconds_again`,
    `an_acceptance_waits_when_the_queue_has_no_room_and_is_made_when_it_has`,
    `an_acceptance_for_a_flight_not_in_view_is_tried_again_for_thirty_seconds_then_said_dropped`,
    `an_acceptance_for_a_flight_in_view_but_unbound_is_not_made_from_an_unbound_view`),
    `tests/operator_training.rs` (`undo_after_the_neighbour_accepts_reverses_the_controllers_own_entry`,
    `undo_after_the_controllers_own_acceptance_is_refused_and_reverses_nothing_earlier`),
    `crates/oa-display/tests/interaction.rs` (`an_accept_kept_from_the_undo_record_leaves_the_entry_before_it`).

- **OA-TRN-015** A pilot that cannot take a clearance says so at once and flies nothing: an altitude outside the sector
  (0 to 45,000 ft, both inclusive) is `UNABLE: ALTITUDE OUTSIDE THE SECTOR`, and a fifth clearance while four wait is
  `UNABLE: PILOT BUSY`.
  - **Source.** The sector is ours; the limit of four is the pilot model's.
  - **Tests.** `src/training_tests.rs` (`an_altitude_outside_the_sector_is_refused_by_the_pilot_at_exactly_its_bounds`,
    `a_pilot_with_four_clearances_waiting_is_busy_for_a_fifth`).

- **OA-TRN-016** A live session does not take a word of the pilot: it refuses it with
  `TRAINING ENTRY IN A LIVE SESSION: WORD` (message 764), counts it, and passes nothing to the engine.
  - **Source.** Ours.
  - **Hazard.** HZ-DISPLAY-004.
  - **Tests.** `src/training_tests.rs` (`a_word_of_the_pilot_is_refused_by_a_live_session_by_name_and_counted`),
    `tests/operator_training.rs` (`a_live_session_refuses_the_words_of_a_pilot_and_counts_them`).

## The scenario

- **OA-TRN-017** A scenario is refused with the line and the field when it is wrong: the header is `OA-TRAINING<TAB>1`;
  there is at least one and at most 32 aircraft; a callsign is 1 to 8 letters or digits; an address is 1 to FFFFFF in
  hexadecimal and is not repeated; a position is on the globe; an altitude is 0 to 45,000 ft; a speed is 100 to 500 kt;
  a heading is 0 to 359; the position that holds the flight is 1 or 2; the file is UTF-8 and at most 16 KiB. Each bound
  is exact: the value on it is taken and the next is refused.
  - **Source.** The speed bounds are the demo's (OA-DEMO-008); the rest are ours.
  - **Tests.** `src/training_tests.rs` (`each_field_of_an_aircraft_is_held_to_its_bounds_exactly`,
    `a_scenario_has_at_most_thirty_two_aircraft`, `a_scenario_file_is_at_most_sixteen_kib`,
    `a_scenario_needs_its_header_an_aircraft_and_utf8`,
    `a_position_off_the_globe_a_wrong_field_count_and_a_repeated_address_are_refused_by_line`).

- **OA-TRN-018** The simulator keeps no more than 8 MiB of its traffic as a recording; past that the recording stops
  growing and the run goes on. The cutoffs asked of it are the console's own: one for each `NEXT`, and none past the
  console's 512 frames (`no recorded receipt group remains`).
  - **Source.** Ours; the 512 frames are the console's own limit.
  - **Residual risk.** A run longer than the kept recording has a recording that ends early; its input log is whole.
  - **Tests.** `src/training_tests.rs` (`the_traffic_kept_stops_growing_at_eight_mebibytes_and_the_run_goes_on`).

## What training does not change

- **OA-TRN-019** The training mode adds no dependency to the engine and no package that measures, tests or demonstrates
  to a product program: the pilot model it uses is a product package (`role = "product"` in
  `crates/oa-pilot-sim/Cargo.toml`), checked by `oa-trace`.
  - **Source.** Ours (the role rule of `oa-trace`).
  - **Tests.** `tools/oa-trace` (the role check, run in CI), `tools/oa-regional-session/tests/operator_training.rs`
    (the run of the pilot model inside the session).

- **OA-TRN-020** The engine does the same work in both modes: the frames of a training session differ from the frames
  of the same traffic in a live session by the status of kind 26 alone. The safety nets, the tracker and the flight
  data run unchanged on the simulator's traffic. The one rule of its own is which entry `UNDO` reverses after an
  acceptance (OA-TRN-014).
  - **Source.** Ours.
  - **Tests.** `src/training_tests.rs` (`a_training_frame_differs_from_a_live_frame_of_the_same_traffic_by_the_one_status`),
    `tests/operator_training.rs` (`a_training_frame_differs_from_a_live_frame_of_the_same_traffic_by_the_one_status_in_a_run`).
