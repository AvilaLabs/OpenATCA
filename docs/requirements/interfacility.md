# Interfacility exchange (row w4-17)

The flight plan transfer, the handoff and the point-out between a facility and its neighbour, built on the public parts of
interfacility messages, tested against a simulated neighbour. Crate `oa-ifc` (the messages, the wire form, the link, the
simulated neighbour and the controller's notices) and `tools/oa-regional-session/src/interfacility.rs` (the bridge to the
flight table and the point-out book).

**What is not here, and why.** The real message definitions of an ERAM or a STARS neighbour are not public. This is a HOLE,
tied to row x-08 of the plan: until they are in hand, the wire form, the mnemonics and every field marked UNSOURCED below are
ours, and what the simulated neighbour answers shows only that the layer agrees with itself, not that it meets ERAM or STARS.

No transport is connected. A session drives the bridge only with a simulated neighbour, by an option (OA-IFC-034).
The public document read for the shape of the exchange is the NAM Common Coordination ICD, NAS-IC-21009205 Rev G (the ERAM to
non-US ACC interface), whose own text refers to ICAO Doc 9694 for the AIDC messages it follows. ICAO Doc 4444, Doc 9694 and
Doc 10037 (AIDC) and the EUROCONTROL OLDI specification were looked for on disk and are not held here, no copy was fetched,
and they were not consulted. The orders read are JO 7110.65BB (effective 20 February 2025) paragraphs 5-4-5, 5-4-6, 5-4-7
and 13-1-15 and JO 7210.3 12-6-1c; the ERAM to non-US ICD NAS-IC-82422100 3.2.2.2 for the detection bound.

**Not built, as missing from this row.** The handoff track update (the RTU of the NAM document), the procedural transfer of
control and its acceptance (TOC, AOC), the free text of a point-out (Field 31 c), a transport between hosts (the link is a state machine
the caller feeds bytes and the time; OA-IFC-037 has the wire between two engines of one host), plan transfer on the receiving side (a plan a neighbour sends
only confirms a flight we hold, OA-IFC-022), and an entry of our controller that sends a plan (OA-IFC-035 has the others).

**Our limits and times, in one place.** Every value below that is not a quoted figure is ours and is marked so where it is
stated: two retries, OA-IFC-012; probe and open times, OA-IFC-008 and OA-IFC-009; the 32-place tables of the link,
OA-IFC-010 and OA-IFC-016; the 8 neighbours and 64 bound flights of the bridge, OA-IFC-022; the three times of the
standing check, OA-IFC-032.

## Messages and fields

- **OA-IFC-001** The exchange has sixteen kinds of message, each with a three-letter mnemonic that no other kind shares:
  plan transfer (`PLN`), handoff initiate, accept and retract (`HOI`, `HOA`, `HOR`), handoff confirmation and failure
  (`HOK`, `HOF`), point-out request, approve, refuse and
  cancel (`PRQ`, `PAP`, `PRF`, `PCN`), the acknowledgement (`ACK`), the refusal (`REJ`), the statement of what
  a side holds of a flight (`HLD`, OA-IFC-032), and the link's own request, answer and probe (`LNQ`, `LNS`, `ALV`). The plan transfer, the handoff's five and the point-out's four are the ten exchanges a
  neighbour answers. A message carries the sender, the receiver, the connection each is on (OA-IFC-027), its own number (000 to 999) and, by kind, the number of the message it answers: required for an accept, a
  retract, an approve, a refuse, a cancel, an acknowledgement, a refusal and a link answer; optional for a handoff initiate,
  a point-out request and a statement (one with it answers a statement); absent for a plan transfer, a handoff confirmation and failure, a link request and a probe. Each
  handoff message carries the handoff's identity (OA-IFC-028), and an acknowledgement or a refusal of one repeats it. A message with a reference where the kind
  has none, or none where it needs one, is not valid.
  - **Source.** NAS-IC-21009205 Rev G Part II 3.6 and 3.7 give a handoff (RTI, RLA, RTU, RTA) and a point-out (POI, PLA,
    POA, POJ) their messages and answers, and Table 18 to Table 25 give each its fields; B.1.8.3 has the retraction as an RTA
    from the initiator naming the RTI. The sixteen kinds, the mnemonics and the table of which carry a reference are ours: the
    ICD's messages are ERAM to non-US, and the domestic ones are not public (the hole above).
  - **Our own choice.** All of the table of kinds. Mnemonics are not those of the ICD on purpose, so a message of ours is
    never taken for one of theirs.
  - **Residual risk.** A real neighbour speaks other messages: the layer cannot talk to one until its definitions are mapped.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/message.rs` (`the_sixteen_kinds_have_their_own_mnemonic_and_reference_rule`,
    `a_message_number_runs_000_to_999_and_a_reference_likewise`, `a_flight_is_named_in_full_by_every_message_of_it`).

- **OA-IFC-002** Each field has a rule and a message that breaks one is not valid and is not sent: a facility is four
  characters, a letter first, then letters or digits; a sector is two letters or digits, and `00` leaves the choice to the
  receiver; an aircraft identification is two to seven characters, a letter first; the beacon code is 0 to 0o7777; a
  departure or destination is a facility designator; a position is within 90 degrees of latitude and 180 of longitude, as
  millionths of a degree, with a level 0 to 999 hundreds of feet; the estimate is a minute of the day, 0 to 1439; the aircraft
  type is two to four characters and the boundary fix two to five, a letter first; the route is one to 64 of letters, digits,
  `.` and `/`, no space.
  - **Source.** NAS-IC-21009205 Rev G Part II 2.1 (Field 03), 2.2 (Field 07: the aircraft identification begins with a letter
    and has at least two characters; the code in octal), 2.4, 2.6, 2.7, 2.8, 2.9, 2.12 (Field 31: a facility of four letters,
    a sector of two characters, `00` for the receiver to determine) and 2.13 (Field 32: position, speed, heading, altitude).
  - **Our own choice.** The limits that the ICD gives no number for: seven characters for an identification, the 64 bytes and
    the character set of a route, the millionths of a degree, the minute of the day.
  - **Residual risk.** A real route longer than 64 characters cannot be carried; the plan transfer then fails to be sent and
    the controller coordinates by voice.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/message.rs` (`a_facility_designator_is_four_characters_a_letter_first`,
    `an_aircraft_identification_is_two_to_seven_characters_a_letter_first`,
    `the_code_the_level_the_position_and_the_estimate_have_their_limits`,
    `the_type_the_boundary_fix_and_the_route_have_their_limits`,
    `a_sector_is_two_characters_and_an_ack_may_route_to_none`).

- **OA-IFC-003** Every field of every message has a row, in wire order, that says where it comes from: public (the document
  and revision), ours (and why), or UNSOURCED (no public source states it; ours until one does). The fields marked UNSOURCED
  are exactly: the code of a point-out approval and of a refusal, all four flight fields of a point-out cancel, and the state
  an acknowledgement states. A new UNSOURCED field is a decision, and the test that pins the list fails until it is made.
  - **Source.** Ours: no document is the source of this list; it is the rule that every field is sourced or marked.
  - **Residual risk.** Marked fields are guesses at what a neighbour needs, and the ICD gives no cancel for a point-out
    (B.1.8.4 has none, and 2.2.5.2 says automation point out negotiation is not supported); a neighbour that does not accept a
    cancel leaves the point-out to the 60 second expiry of the point-out book.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/message.rs` (`every_field_of_every_message_has_a_row_in_wire_order_with_its_source`,
    `the_fields_no_public_source_states_are_marked_and_are_these`).

## The wire form

- **OA-IFC-004** A message has one text form, `(KIND FROM TO CONNECTION THEIRS|- NNN REF|- fields...)` with the fields in the order of its rows,
  one space between tokens: the flight is `ACID CODE DEP ARR` with the code as four octal digits; a position is a signed
  latitude, a signed longitude in millionths of a degree and a three-digit level; a signed number has no leading zero and is
  written `+0` for zero; a handoff's identity is three tokens (offering facility, start number, count), after the flight, and
  `- - -` in an answer that names none. A statement has the flight's GUFI as 32 hexadecimal digits, or `-`, before the
  flight, then its count, the holder (a facility, `-` for not held, `0` for no owner known, `1` for a flight held under
  another identity, `2` for a facility the side has no designator for, `3` for a flight with no owner that somebody had) and the open offer (its identity, `KZMP - -` for one with none, `- - -` for none). What `encode` makes, `decode` reads back to the same message, and what `decode` accepts, `encode`
  writes back to the same bytes.
  - **Source.** Ours: the ICD's messages are parenthesised fixed-position text (for example `(RTI...)`), which is the
    model; the layout is ours.
  - **Residual risk.** None known beyond OA-IFC-001.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/message.rs` (`what_decode_accepts_encode_gives_back_and_what_encode_makes_decode_reads`,
    `the_wire_form_of_a_handoff_is_the_one_in_the_module_notes`,
    `each_thing_a_side_can_hold_of_a_flight_has_its_own_wire_form`).

- **OA-IFC-005** A frame that is not exactly the canonical form of one valid message is refused by name and nothing is
  repaired: no frame, parentheses missing, an unknown or lower-case mnemonic, a token count that does not fit the kind, a
  token that is not in its field's form (the number of the token is said), a field that fails its rule, or a reference where
  the kind has none. No single-byte change to any canonical frame gives a frame that is accepted and is not itself canonical.
  - **Source.** Ours.
  - **Residual risk.** A neighbour that sends a frame with extra spaces or a lower-case letter is refused until its form is
    mapped; the refusal is counted (OA-IFC-017).
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/message.rs` (`a_frame_that_is_not_one_canonical_message_is_refused_and_not_repaired`,
    `a_reference_is_refused_where_the_kind_has_none_and_needed_where_it_must_have_one`,
    `no_one_byte_change_to_a_frame_gives_another_message_that_does_not_round_trip`).

- **OA-IFC-006** A frame is at most 192 bytes (`WIRE_MAX`); a longer one is refused as too long before it is read, and the
  longest valid message, a plan transfer with the longest of every field, fits.
  - **Source.** Ours: the bound is the longest valid message rounded up; the ICD does not bound its message in bytes.
  - **Residual risk.** None known.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/message.rs` (`a_message_is_at_most_192_bytes_and_the_longest_one_fits`).

## The link

- **OA-IFC-007** A link is inactive until it is asked to open, opening while its request waits, up when the neighbour answers
  with a link answer that names that request's number, lost when it is not answering, and then asks again. Until it is up it
  takes nothing but the neighbour's own request to open and the answer to its own; every other message is ignored and
  counted. A message that is not from the neighbour to us is dropped and counted, never answered. A request to open from the
  neighbour is answered at once by a link that has been asked to open.
  - **Source.** NAS-IC-21009205 Rev G B.1.6 (the exchange begins with an initialization request and its answer, and a message
    before it is not accepted). The states and the answer naming the request are ours.
  - **Residual risk.** None known beyond OA-IFC-027.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`only_an_answer_that_names_our_request_brings_the_link_up`,
    `a_request_to_open_from_the_neighbour_is_answered`,
    `a_message_for_another_unit_or_from_another_is_dropped_and_counted`).

- **OA-IFC-008** A request to open that is not answered is sent again, the same message, every 5 seconds (`OPEN_RETRY_MS`),
  three times in all (`OPEN_TRIES`); the one after that finds the link lost for the cause `OpenFailed` and the link asks
  again every 10 seconds (`REOPEN_MS`) until it is answered. At 4,999 ms nothing is sent; at 5,000 ms it is.
  - **Source.** NAS-IC-21009205 Rev G B.1.6: the initialization request is repeated "after a mutually agreed time". The 5
    seconds, the three tries and the 10 seconds are ours.
  - **Residual risk.** A neighbour that takes longer than 15 seconds to come up is shown as lost while it starts.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`an_unanswered_request_to_open_is_sent_three_times_then_the_link_is_lost_and_asks_again`).

- **OA-IFC-009** A link that has had no sign for 5 seconds (`ALIVE_IDLE_MS`) that it is heard (OA-IFC-029) sends a probe, and one probe is sent again 5
  seconds after the last (`ALIVE_REPLY_MS`); when two probes (`ALIVE_MISSES`) have gone unanswered, the link is lost for the
  cause `Silent`, at 15 seconds without a sign, inside the 60 seconds in which a failure must be found. A probe from the
  neighbour is answered at once.
  - **Source.** NAS-IC-82422100 3.2.2.2: the interface "is designed to detect and recover from failures within 60 seconds";
    its health monitoring interval is 5 seconds. The probe, the two misses and the answer to a probe are ours; the 15 seconds
    follow from them and a test holds them to `DETECT_BOUND_MS`.
  - **Residual risk.** A neighbour that is slow but answering is not lost.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`a_silent_neighbour_is_probed_after_five_seconds_and_lost_after_two_probes_go_unanswered`,
    `an_answer_to_a_probe_keeps_the_link_and_a_probe_of_the_neighbour_is_answered_at_once`).

## The exchanges

- **OA-IFC-010** An exchange is sent only on a link that is up, and only if its message is valid and of an exchange kind;
  each refusal has its own name (`NotUp`, `NotAnExchange`, `Invalid`). Numbers count up from the link's own and come round to
  000 after 999. One exchange of a kind is open for a flight at a time: a second is refused as `AlreadyOpen`, and another kind
  or another flight is not. The link holds at most 32 exchanges waiting for an answer (`PENDING_CAP`); the 33rd is refused as
  `TableFull` and nothing is dropped to make room.
  - **Source.** The sending of a message with its own number is B.1.7.2 of the ICD. The one open exchange of a kind for a flight
    and the table of 32 are ours.
  - **Residual risk.** More than 32 flights handed off in the same six seconds are refused; the controller sees the refusal and
    coordinates by voice.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`an_exchange_is_sent_only_on_a_link_that_is_up_and_each_refusal_has_its_name`,
    `the_exchange_table_holds_thirty_two_and_the_thirty_third_is_refused`,
    `message_numbers_count_up_and_come_round_to_000_after_999`).

- **OA-IFC-011** Each kind waits for its answer a time of its own: 60 seconds for a plan transfer (`PLAN_REPLY_MS`) and 6
  seconds for a handoff initiate, accept and retract (`TRANSFER_REPLY_MS`) and for a point-out request, approve, refuse and
  cancel (`POINT_OUT_REPLY_MS`). The message is sent again at the limit and not before: one millisecond short it is not.
  - **Source.** NAS-IC-21009205 Rev G Part III 6.1: the response to a flight planning message "under 60 seconds at least 99%"
    of the time, and for the messages of the transfer of control (RTI, RTA, RTU) "less than six seconds maximum". Taking the
    6 seconds as the time to wait for an answer, and applying it to a point-out, are ours: the ICD gives a point-out no
    answer time (Table 22 to Table 25).
  - **Residual risk.** A neighbour that answers in 6 to 6.1 seconds is sent the message again and the repeat is a duplicate it
    answers the same way (OA-IFC-016); the cost is one more frame.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`each_kind_waits_its_own_time_for_an_answer_and_sends_again_at_the_limit_not_before`);
    `crates/oa-ifc/tests/sim.rs` (`an_answer_one_millisecond_before_the_wait_is_over_needs_no_resend_and_one_at_it_gets_one`).

- **OA-IFC-012** A message with no answer is sent again twice (`RETRIES`), the same bytes under the same number, and at the
  third limit the exchange fails with the cause `NoAnswer`, once, and is no longer open. A message that finds no room among
  the eight a call hands out (`OUT_MESSAGES`) is not sent and not counted as a try or a missed probe: it goes at a later
  call; an answer that arrives later is
  nobody's and is counted. The same exchange can then be opened again.
  - **Source.** NAS-IC-21009205 Rev G B.1.7.2: "resend the original message—using the same message number—a VSP number of
    times before declaring failure", and B.1.8.1: "If no logical response (RLA or LRM) to an RTI is received after a specified
    number of retries, the handoff should be marked as failed to the initiating controller" (B.1.8.4 the same for a point-out).
    The number of retries, two, is ours (the ICD leaves it a site parameter, VSP).
  - **Residual risk.** 18 seconds go by before a controller is told that a handoff failed (three waits of six); a faster
    figure is for the facility to set.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`a_message_is_sent_again_twice_and_then_fails_with_no_answer`);
    `crates/oa-ifc/tests/link.rs` (`a_message_with_no_room_in_a_call_is_not_counted_as_a_try`).

- **OA-IFC-013** An answer is matched to its exchange by the number it names; an acknowledgement of a handoff message must
  also name the same handoff, and a refusal that names one likewise. A second answer to the same
  exchange, and an answer that names no exchange, are not applied and are counted. A refusal ends the exchange with its reason.
  - **Source.** NAS-IC-21009205 Rev G B.1.7 (a response names the message it answers); the rest is ours.
  - **Residual risk.** None known.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`an_answer_is_matched_by_the_number_it_names_and_by_nothing_else`).

- **OA-IFC-014** An acknowledgement that states another picture than the one sent is counted once for its exchange, in
  `coordination_peer_state_differs` (the counter of row w5-06). It differs when the state it names is not the one the kind
  expects, and, for a handoff initiate and a point-out request, when it names no sector, another facility, or another sector
  than the one asked of (a request asked of sector `00` leaves the choice to the receiver: any sector of the neighbour is the
  answer, none is not). The others state only their state. A refusal states no picture and is not counted here; the exchange
  is reported to the controller either way (OA-IFC-021).
  - **Source.** Ours: the counter is defined by the monitoring row (docs/safety/field-monitoring.toml), "coordination
    exchanges whose acknowledged state differs from the state we sent, one count per exchange".
  - **Residual risk.** What a neighbour's acknowledgement states is UNSOURCED (OA-IFC-003); a real one may state less, and the
    counter would then count every exchange or none.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`an_acknowledgement_that_states_another_picture_is_counted_once_for_the_exchange`,
    `a_state_and_a_route_both_wrong_are_one_count_and_a_refusal_is_none`).

- **OA-IFC-015** When the link is lost, every exchange waiting for an answer fails in the same call that finds the link lost,
  with the cause `LinkLost`, in the order they were sent, and none is sent again; the link then asks to open again. When the
  link is closed on purpose, the link's waiting exchanges end as `Closed`, which is not a loss and has no notice of its own
  (the session tells what it had open, OA-IFC-031), and what the link kept to answer repeats is forgotten.
  - **Source.** NAS-IC-21009205 Rev G B.1.8.1 and B.1.8.3 (a handoff or a transfer with no response is failed to the
    controller). Failing all of them at the loss, and the cause, are ours.
  - **Residual risk.** None known.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`losing_the_link_fails_every_waiting_exchange_at_once_and_none_is_sent_again`,
    `closing_the_link_ends_the_waiting_exchanges_as_closed_and_forgets_the_kept_answers`).

- **OA-IFC-016** A request from the neighbour is handed to the application once and answered once. A repeat of it (the same
  number and the same message, on the same connection) is not handed on again: it gets no answer while the first waits for one, and the same
  answer again when there has been one. The link keeps 32 requests (`INBOUND_CAP`): when 32 wait for an answer a new one is
  refused with `TableFull`, counted and reported to the application, which tells the controller; when the 32 have all been answered the oldest answer is forgotten to make room.
  - **Source.** NAS-IC-21009205 Rev G B.1.7.2: the same message number "so that the receiving station can easily distinguish
    exact duplicates". The table, and what is forgotten, are ours.
  - **Residual risk.** A request repeated after its answer was forgotten, 32 requests later, is handed on as new; the bridge
    acknowledges an offer or a point-out that is open again as it did (OA-IFC-028).
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`a_request_is_given_once_answered_once_and_a_repeat_gets_the_same_answer_again`,
    `thirty_two_unanswered_requests_fill_the_table_and_the_next_is_refused_for_room`,
    `when_the_table_is_full_of_answered_requests_the_oldest_is_the_one_forgotten`).

- **OA-IFC-017** A frame from the neighbour that cannot be read is counted. When its header can be read and is to us from the
  neighbour, it is answered with a refusal naming the reason `Format` and the frame's number; otherwise nothing is sent. A
  link that is not up answers nothing. A statement (OA-IFC-032) that cannot be read is counted and not answered: its number
  is not one of the exchanges'.
  - **Source.** NAS-IC-21009205 Rev G B.1.7.1: a message that fails a syntactic or semantic check is answered with an LRM; the
    reason codes of this layer are ours.
  - **Residual risk.** None known.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`a_frame_with_a_sound_header_and_an_unreadable_body_is_answered_with_a_refusal`).

## The simulated neighbour

- **OA-IFC-018** The simulated neighbour (`oa_ifc::sim`) holds its own end of the link and answers on it, with a wire of its
  own that holds up to 32 frames, each delayed 20 ms. It acknowledges with the state and, for a handoff or a point-out, the
  sector it routed to; it confirms an accept of its own once it is acknowledged; it can stay silent, state another state, route to another sector, or refuse with any reason; its
  controller accepts a handoff and approves or refuses a point-out after 2 seconds, or never; a retraction or a cancel stops
  what its controller was about to do. It also offers us a handoff.
  - **Source.** Ours: it stands in for a neighbour whose messages are not public (the hole above).
  - **Residual risk.** It agrees with the layer because it was written with it. It does not show the layer meets ERAM or STARS.
  - **Tests.** `crates/oa-ifc/tests/sim.rs` (`the_neighbour_answers_a_handoff_with_its_state_and_the_sector_it_routed_to`,
    `a_handoff_with_no_sector_is_routed_to_the_sector_the_neighbour_chooses`,
    `a_silent_neighbour_leaves_the_exchange_to_fail_with_no_answer_while_the_link_stays_up`,
    `a_neighbour_that_states_another_state_or_another_sector_is_counted`,
    `a_neighbour_that_refuses_gives_its_reason`,
    `the_neighbours_controller_accepts_a_handoff_and_approves_or_refuses_a_point_out_later`,
    `a_retraction_or_a_cancel_stops_what_the_neighbours_controller_was_about_to_do`).

- **OA-IFC-019** Cutting the wire drops what is on it and what is sent after, in both directions; each end then finds the link
  lost by its own silence (ours in 15 seconds from the last frame heard, OA-IFC-009), fails what waited in that call, and
  asks to open again; when the wire is restored the next request to open is answered and the link is up again, and it carries
  traffic.
  - **Source.** Ours.
  - **Residual risk.** None known.
  - **Tests.** `crates/oa-ifc/tests/sim.rs` (`a_cut_wire_drops_what_is_on_it_and_each_end_finds_the_other_lost`,
    `a_restored_wire_brings_the_link_up_again_from_the_next_request_to_open`).

- **OA-IFC-020** A plan transfer, a handoff and a point-out are each exchanged with the simulated neighbour end to end: sent,
  acknowledged with the state the kind expects, and, for the two the neighbour's controller decides, followed by its accept or
  its approval naming the number of the request; the same for a handoff the neighbour offers us. No exchange of a clean run
  counts a differing picture.
  - **Source.** Ours.
  - **Residual risk.** As OA-IFC-018.
  - **Tests.** `crates/oa-ifc/tests/sim.rs` (`a_plan_transfer_a_handoff_and_a_point_out_are_exchanged_with_the_neighbour_end_to_end`,
    `the_neighbour_can_offer_us_a_handoff_which_we_answer_and_accept`).

## What the controller is told

- **OA-IFC-021** An exchange that did not complete gives the controller one notice in fixed words that names the exchange
  (PLAN, HANDOFF or POINT OUT), the flight and the neighbour, says why, and says what to do, as message rows 767 to 770:
  `<what> <flight> TO <peer> NOT COMPLETED, LINK LOST - COORDINATE BY VOICE` (a handoff the neighbour offered, a
  point-out it asked for and a plan it sent say `FROM <peer>`), `... NOT COMPLETED, NO ANSWER - COORDINATE BY
  VOICE`, `... REFUSED: <reason> - COORDINATE BY VOICE` (eight reasons, each its own words) and `<what> <flight> TO <peer>:
  NEIGHBOUR HOLDS A DIFFERENT PICTURE - COORDINATE BY VOICE`. An exchange that completed as sent, and one the caller closed,
  give none. The session's other endings are message rows 771 to 777 and 820 to 822: retracted by the neighbour, not entered in the
  table, not taken for a full table, not completed because the flight ended, failed at the neighbour, not answered in time,
  not known after a restart, ended because the flight's data changed, the count of notices lost, and a plan not taken. Rows
  778, 823 and 824 are those of the standing check (OA-IFC-032). A notice is never longer than 111 characters.
  - **Source.** JO 7110.65BB 5-4-5 (transferring handoff), 5-4-6 (receiving) and 5-4-7 (point out) give verbal coordination
    as what a controller falls back on: "EN ROUTE: Automated approval may be utilized in lieu of verbal approval. If the
    receiving controller takes no action, revert to verbal procedures." The words are ours.
  - **Residual risk.** A session shows it by OA-IFC-036; a program that uses the bridge without a session shows nothing by itself.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/sim.rs` (`the_controller_reads_what_did_not_complete_and_is_sent_to_voice`,
    `every_reason_has_its_own_words_and_no_notice_is_longer_than_the_room_for_it`).

## In the session

- **OA-IFC-022** The session binds a flight of its table, and the subject of its point-out, to the flight a message names, once
  and from the table's own record (callsign, beacon code, four letters of departure and arrival); nothing finds a flight by
  its callsign, and a message about a flight not bound is answered with a refusal (`UnknownFlight`) and counted. A handoff the
  controller offers is shown offered at once; it is accepted in the table when the neighbour's accept arrives, cleared when the
  neighbour acknowledges its retraction, and a handoff asked of sector `00` takes the sector the neighbour routes it to. We
  offer only a flight we hold. A
  handoff the neighbour offers is offered to us in the table and accepted when the controller accepts and the neighbour
  acknowledges. A point-out goes through the point-out book as the controller's own entries do (OA-FLT-068 to OA-FLT-071). A
  handoff that is refused is cleared; one that has no answer, or whose link is lost, is cleared and marked in doubt, so the
  ownership line reads `HANDOFF ?` until the two sides agree or it is settled (OA-IFC-031, OA-IFC-032); one whose neighbour states another picture is marked in
  doubt. Our controller sends the plan of a flight we hold: the flight, its type and its assigned altitude are the table's,
  the boundary fix, the estimate there and the route are given with the entry, for the table holds none of them. One with no
  type or no single assigned altitude in whole hundreds of feet is refused and nothing is sent; a plan the neighbour refuses or
  does not answer is told. A flight plan a neighbour sends is acknowledged as held when the table has the flight under the whole of its
  identity, and changes nothing of it. Any other is refused as `UnknownFlight`, counted, and told once to our controller: no plan puts a
  flight in the table. No transport is
  connected. The most that is held is 8 neighbours, 64 bound flights and 32 open exchanges for each neighbour (ours).
  - **Source.** JO 7110.65BB 5-4-5 and 5-4-6 (a handoff is initiated, accepted and, when it fails, coordinated by voice);
    the use of doubt, the ownership line and the NAM adapters' rule that the caller maps the exact flight are this
    repository's own (OA-FLT-045, OA-A7-006).
  - **Our own choice.** Doubt on a handoff whose outcome is unknown; the table follows the neighbour's answer except for the
    offer; taking control (`Take`) is not done by the exchange.
  - **Residual risk.** A plan is sent when the controller enters it, never by itself, and an amendment after it is not sent;
    an interim altitude in force is not in it. What a session logs of the exchange is OA-IFC-034. What a neighbour's plan says of a flight we hold (type,
    altitude, estimate, route) is not compared with ours: a difference is not told.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility.rs`
    (`a_neighbour_that_states_another_picture_is_counted_and_the_handoff_is_in_doubt`,
    `a_run_in_which_the_neighbour_agrees_counts_no_differing_picture`,
    `a_plan_sent_to_a_neighbour_has_the_tables_own_flight_type_and_altitude`,
    `a_plan_the_neighbour_refuses_is_told_to_the_controller`,
    `a_plan_that_cannot_be_stated_in_full_is_not_sent`);
    `tools/oa-regional-session/tests/interfacility_findings.rs`
    (`a_flight_plan_from_a_neighbour_confirms_a_flight_we_hold_and_no_other`, `an_incoming_handoff_is_said_to_come_from_the_neighbour`).

## A lost link

- **OA-IFC-023** Each neighbour whose link is lost is a required status of the frame (kind 29), named, with the words of
  OA-DSP-197, and is said as the last part of the track-loss row (OA-DSP-198); it stands while the link is lost and is gone
  when the link is up. It is no line of the banner, whose two rows it would take from a lost radar. A link that has not yet
  come up and is still asking is not lost, nor is one our own side has not opened or has closed: nothing failed, and what was
  open on it has been told (OA-IFC-031). A session with no link has the frames it always had.
  - **Source.** JO 7110.65BB 13-1-15: "In the event of a loss of connectivity to an adjacent ERAM facility, continue use of
    EDST with appropriate recognition that alert data may be affected." `docs/design/DEGRADED_STATES.md` state 5.
  - **Residual risk.** The words say that alert data may be affected, as the paragraph says, and say nothing of which alerts;
    the neighbour's flights near the boundary are the ones concerned and the engine does not mark them. No row says that a
    link is closed, and no flight is checked with that neighbour while it is.
  - **Hazard.** `HZ-DISPLAY-004` (a detected state published as a required status naming what failed).
  - **Tests.** `tools/oa-regional-session/tests/interfacility_drill.rs`
    (`a_link_cut_in_the_middle_of_a_handoff_is_followed_to_the_status_the_ownership_line_and_the_end`,
    `a_session_with_no_link_lost_has_no_link_status`);
    `tools/oa-regional-session/tests/interfacility.rs` (`peer_links_are_lost_only_when_the_link_says_so`).

- **OA-IFC-024** A drill cuts the link in the middle of a handoff and follows it to the end: the handoff is offered and shown
  so; the link is cut; at 15 seconds from the last frame the link is lost and a status names the neighbour with the words of
  13-1-15 (kind 29, required, presented in the display's report, no required item left unshown); the handoff is cleared and in
  doubt, the ownership line reads `HANDOFF ?`, and the controller's notice says that the handoff was not completed because the
  link was lost and to coordinate by voice; the wire is restored; the link comes up, the status goes, and the handoff can
  be offered again; a statement of the neighbour's that agrees ends the doubt.
  - **Source.** `docs/design/DEGRADED_STATES.md` state 5 (drilled the way the feeds are) and JO 7110.65BB 13-1-15.
  - **Residual risk.** The drill runs on the simulated neighbour; the notice is read from the bridge, not from the frame.
  - **Hazard.** `HZ-COORDINATION-001` and `HZ-DISPLAY-004`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_drill.rs`
    (`a_link_cut_in_the_middle_of_a_handoff_is_followed_to_the_status_the_ownership_line_and_the_end`);
    `tools/oa-regional-session/tests/interfacility.rs`
    (`a_handoff_offered_and_acknowledged_when_the_link_is_lost_is_cleared_and_in_doubt`,
    `a_handoff_accepted_before_the_link_was_lost_is_not_put_in_doubt_by_the_loss`).
  - **Our own choice.** A handoff that was offered, acknowledged and not yet taken when the link is lost is not known to have
    been completed: the loss ends the offer on both sides, whoever made it, marks it in doubt and tells each controller. One already
    applied by its owner is never cleared; it is marked in doubt and told while its confirmation is open. A point-out open
    at the loss is told and cancelled in the book. What the two then hold is compared when the link is back (OA-IFC-032).

- **OA-IFC-025** The counter `coordination_peer_state_differs` is read from the links through the bridge and is a field
  indicator of `HZ-COORDINATION-001` in `docs/safety/field-monitoring.toml` (it was a gap, `FIELD-MON-COORDINATION-PEER`);
  it counts nothing in a run in which the neighbour agrees, and one for each acknowledgement that states another picture.
  - **Source.** `docs/safety/field-monitoring.toml`, row w5-06.
  - **Residual risk.** No in-service baseline: the target is set from the first quarter of reports.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility.rs`
    (`a_neighbour_that_states_another_picture_is_counted_and_the_handoff_is_in_doubt`,
    `a_run_in_which_the_neighbour_agrees_counts_no_differing_picture`).

## Two facilities agreeing

- **OA-IFC-026** Two facilities do not go on holding different beliefs about who has a flight, or about a handoff open
  between them, without both controllers being told that they do. No protocol can give agreement over a link that can fail,
  so what is claimed is that a difference is found and told, whatever caused it (OA-IFC-032). A test runs every sequence, to
  a depth of six actions (five for the two largest sets), of fourteen sets of actions on two bridges, or three: the wire (offer, accept, retract, delivery,
  loss, duplication, reordering, time-out, a restart of the neighbour) for one flight and for two; the records (an amended
  code, an ended flight, a clock stepping back); restarts of either side and a handoff back after control is taken; an
  accept and a retraction with a time in which only the link's own frames get through; both tables holding their own facility
  as the owner; either controller cancelling in its own table before and after an accept; after a confirmed accept, a take
  entered in one table only, a cancel, a cancel and an offer again between two calls, a settling by either controller, and a
  restart whose flights are bound only later; a handoff with a third unit; records written at the clock's time after it has
  stepped back; two neighbours at once; owners the flight feed writes in its own
  codes on either side, one of a facility nobody has configured among them, during a handoff and where neither table had an owner; and point-outs. A second test runs orders of 24 actions drawn from all of these at
  random, 20,000 of them each time and 4,000,000 when asked for by name. After each, the wire is healed and the run goes on past
  the times of the check. Then **ownership is compared**: the facility that has the flight, by the order of what happened to
  each record (the later of an accept and an owner written), and whether an offer is open between the two and from which. Where they differ, both
  controllers have had a notice of the check since either belief last changed, and both tables have the handoff in doubt; no
  earlier doubt or notice counts. Where they do not, no table has it in doubt, but for a mark a side restarted with. A side whose record has ended must only not be
  thought to have the flight. A handoff with a third unit is not in doubt. Every run of the sets with nothing lost ends with
  the two agreeing. The point-out books hold the same point-outs open, or both controllers have been told, while no
  point-out has timed out.
  - **Source.** Ours; JO 7110.65BB 5-4-5 (verbal coordination when the automated one does not complete).
  - **Residual risk.** The test covers what it runs and no more: the neighbour is this same code, the order of two ticks is
    fixed, there are one or two flights, and the sector of a handoff is not compared, only the facilities. Until the check
    has told (OA-IFC-032) the two may differ in silence. Point-outs are one flight, one neighbour and our requests only,
    have no standing check, and what a book keeps after one has ended (approved or refused) is not compared. It does not run
    plan transfers or a full table.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_exhaustive.rs`
    (`at_rest_the_two_facilities_agree_or_both_controllers_have_been_told`,
    `after_long_random_orders_no_difference_is_left_untold`);
    `tools/oa-regional-session/tests/interfacility_findings.rs`
    (`an_accepted_handoff_that_vanishes_is_told_on_both_sides`,
    `a_take_entered_on_one_side_and_a_cancel_on_the_other_are_told_on_both`,
    `an_accepted_handoff_cancelled_and_offered_again_between_two_calls_is_told_on_both_sides`).

- **OA-IFC-027** Every frame carries the sender's connection, a number made of its start number (new at each start) and the
  count of links it has lost, and the receiver's connection as the sender last heard it. A frame of another connection is
  dropped and counted. A restart of either side loses the link, which ends what was open on both sides (OA-IFC-031); an accepted handoff both
  tables still show is agreed and is not told, and one that changed on a side meanwhile is found by the check (OA-IFC-032). A
  lost link stays lost until the neighbour is heard, even when asked to open. While a link is not up, whichever start of the
  neighbour asks to open is taken as the present one, so that two starts heard in the wrong order do not keep it down. A neighbour that says it has lost the link while ours is up loses ours too; a changed start number is a
  restart, with the same effect. The caller gives the start number and must give a number it has not given that
  neighbour before. A request to open that carries the number of a link that has carried traffic is also a restart, and
  loses the link and tells. An answer kept for a repeat is given again only on the same connection and to the same
  message.
  - **Source.** Ours.
  - **Residual risk.** A start number given twice is not always seen. When the link had been lost before the restart, the
    restarted neighbour's frames look like late ones and are dropped: the silence loses the link and tells, and if it had
    been lost twice or more the link does not come up again until one side is given a new number. A link that restarts
    before it has carried traffic is not seen as a restart. A late frame of the earlier start can be taken as current. A
    late copy of the first request to open, after traffic, loses a good link.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs`
    (`a_neighbour_that_lost_the_link_or_started_again_loses_ours_too_and_old_frames_are_not_taken`,
    `a_neighbour_that_asks_to_open_again_under_the_number_of_an_open_link_has_started_again`,
    `a_number_used_again_for_another_message_is_a_new_request`,
    `two_starts_heard_in_the_wrong_order_do_not_keep_the_link_down`);
    `tools/oa-regional-session/tests/interfacility_findings.rs`
    (`a_neighbour_that_started_again_leaves_both_controllers_told_of_what_was_open`,
    `a_neighbour_that_started_again_under_its_old_number_leaves_both_controllers_told`,
    `an_offer_ended_by_a_lost_link_stays_ended_when_the_neighbour_has_started_again`,
    `after_a_restart_an_accepted_handoff_is_told_only_if_the_two_differ`).

- **OA-IFC-028** A handoff has an identity of its own (offering facility, start number, count), which its accept, retraction,
  confirmation and failure name, and they act on that handoff only. The offering facility decides: an accept is a request,
  shown pending, until the owner answers that it applied it; a retraction stands from when the owner enters it, and an accept
  that crosses it is answered `RETRACTED`. A retraction clears the offer it names from the receiver's table, and the receiver's controller is told if it had accepted.
  Once the owner has applied an accept a retraction is refused where it is entered.
  The owner keeps an applied accept until the receiver confirms it (`HOK`), and a side that gives up on a handoff clears its
  offer and tells the other (`HOF`). Both are owed until they are taken: with no answer they go again, and after a refusal
  they go again 10 seconds later while the flight is bound here. A lost link ends the handoff on both sides, and then nothing
  is owed. No identity is made up: only a handoff that was exchanged is failed to the neighbour, and one a table
  shows with no exchange is the check's to find (OA-IFC-032). An offer heard again while it is open is acknowledged again,
  though the answer kept for it was forgotten. A second offer of a live handoff is refused before anything is sent.
  - **Source.** NAS-IC-21009205 Rev G B.1.8.3 (the initiator retracts). The identity, the confirmation and the failure are ours.
  - **Residual risk.** A real neighbour has no confirmation or failure message; they would have to be mapped or given up.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_findings.rs`
    (`a_retraction_that_crosses_an_accept_stands_on_both_sides_and_the_acceptor_is_told`,
    `once_the_owner_has_applied_an_accept_a_retraction_is_refused_and_nothing_is_sent`,
    `a_second_offer_of_a_live_handoff_is_refused_before_anything_is_sent`,
    `an_accept_that_names_another_handoff_changes_nothing_and_is_answered_so`,
    `an_applied_accept_is_not_cleared_when_the_older_offer_gets_no_answer`,
    `an_acceptor_that_gave_up_unheard_is_told_with_the_owner_and_a_retraction_ends_it`,
    `an_offer_after_a_handoff_that_no_exchange_explained_is_taken`,
    `a_failure_the_neighbour_refuses_is_sent_again_until_it_is_taken`,
    `an_offer_repeated_after_its_kept_answer_was_forgotten_is_acknowledged_again`).

- **OA-IFC-029** Each side learns whether it is heard: a probe carries the number of the last message heard from the other
  side, and only an answer to one of ours, or such a number, is a sign. A link that hears and is not heard is lost on both
  sides within the bound of OA-IFC-009.
  - **Source.** Ours.
  - **Residual risk.** None known.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/link.rs` (`a_link_that_hears_but_is_not_heard_is_lost_within_the_same_bound`);
    `tools/oa-regional-session/tests/interfacility_findings.rs`
    (`a_link_that_carries_one_way_only_is_lost_on_both_sides_within_the_bound`,
    `a_lost_link_asked_to_open_is_still_lost`).

- **OA-IFC-030** The flight table's answer is the answer: an operation the table refuses, by its adapter or by the table
  itself, is counted, is never acknowledged as done, and is told to our controller and to the neighbour. The point-out
  book's is too: an end of a point-out it refuses is told to our controller as not entered. An accept the
  table refuses is rejected and the offer stays open. A handoff is failed or retracted by key only for the unit
  that offered it. The sector of the neighbour that accepts is recorded, and shown, as received; it is not checked against
  the one offered, since who accepts inside the neighbour is the neighbour's business.
  - **Source.** Ours.
  - **Residual risk.** A neighbour that names a sector wrongly is shown as it said.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_findings.rs`
    (`an_accept_the_table_refuses_is_rejected_and_the_offer_stands`,
    `the_table_ends_a_handoff_by_key_only_for_the_unit_that_offered_it`,
    `the_sector_that_accepted_is_shown_when_it_is_not_the_one_offered`);
    `tools/oa-regional-session/tests/interfacility_findings/point_outs.rs`
    (`a_decision_the_point_out_book_refuses_is_told_to_the_controller_who_made_it`).

- **OA-IFC-031** What is open ends when the point-out book gives it up, the link is lost or closed, or the flight ends, with a
  notice; a flight that ends releases its binding and takes no further entry; a full table is told. A clock that steps back
  is held: the bridge's own time goes on, and the hold is given back as the clock runs on, half of each advance, so **until
  it has been given back the bridge's times and time-outs run at half speed**. No write to the table is stamped with the hold,
  so the facility's own sources are not refused as old. An open exchange keeps to the flight's table key: an identity amended
  while it is open does not end or orphan it. A flight is looked at when it is bound: an offer the table then shows with a
  neighbour is one no exchange can complete, so it is cleared, put in doubt and told. Only a handoff between us and a
  neighbour, one of us at each end, is touched. On every tick, and before every message and controller entry, the table is
  compared with the open exchanges: one whose handoff the table no longer shows is ended, told, and failed to the neighbour.
  A doubt lasts until a statement of that neighbour's agrees (OA-IFC-032) or the controller settles it (`settle_handoff`): an
  operation that restates the handoff, or one refused, does not end it. A message about a flight another neighbour holds is
  refused (`WrongState`), counted and touches nothing. One point-out of a flight to a neighbour is open at a time: a second,
  to any sector of it, is refused as `AlreadyOpen`, as is one asked before the cancel of the first is answered. A point-out
  cancelled before its request arrived is not opened when it does, for the 18 seconds in which it may still be sent
  (`LATE_REQUEST_MS`), after which its number is another request's; one open when the link is lost ends in both books; a
  point-out has one decision at a time; and one a book holds open with a neighbour that no exchange knows of, after a restart,
  is ended there and told. The most notices kept is 32 (`MAX_NOTICES`), shared equally between the neighbours; past a
  neighbour's share its oldest is dropped, the next taking begins with the count of those dropped, and the doubt marks stay.
  A telling of the standing check never pushes out a notice, and one that is pushed out is not lost: it is made again (OA-IFC-032).
  - **Source.** Ours.
  - **Residual risk.** While a stepped-back
    clock is being caught up a time-out takes up to twice its time: after a step of 30 seconds, for the next 60. A handoff
    another source cancels and offers again to the same unit between two calls of the bridge, while the first was open, looks
    the same as before and is carried on as the first.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_findings.rs`
    (`a_flight_that_ends_releases_its_binding_and_what_was_open_is_told`,
    `a_point_out_open_when_the_link_is_lost_is_told_and_leaves_the_book`,
    `a_flight_that_cannot_be_bound_for_room_is_told`,
    `a_clock_that_steps_back_does_not_stretch_a_time_out_or_stop_a_write`,
    `a_write_after_a_clock_step_leaves_the_sources_able_to_write`,
    `an_amended_code_during_a_handoff_does_not_stop_it`,
    `a_flight_bound_late_has_the_handoff_its_table_shows_looked_at`,
    `an_exchange_the_table_no_longer_shows_is_ended_and_told_once`,
    `a_handoff_we_are_no_end_of_is_left_alone`,
    `a_settled_doubt_comes_back_while_the_two_still_differ_and_goes_when_they_agree`,
    `a_flight_that_ends_while_its_retraction_is_on_the_way_is_said_on_the_other_side`,
    `a_third_neighbour_has_no_say_in_a_flight_another_holds`,
    `a_second_point_out_of_a_flight_to_the_same_neighbour_is_refused`,
    `a_point_out_cancelled_before_it_arrived_is_not_left_open_at_the_neighbour`,
    `a_second_decision_of_a_point_out_is_refused_while_the_first_waits`,
    `a_point_out_found_after_a_restart_is_ended_and_told`,
    `one_neighbours_notices_do_not_push_out_anothers`,
    `notices_past_the_room_for_them_are_counted_to_the_controller_and_the_doubt_stays`;
    `tools/oa-regional-session/tests/interfacility_findings/notices.rs`
    (`a_telling_pushed_out_before_it_was_taken_is_made_again`);
    `tools/oa-regional-session/tests/interfacility_findings/point_outs.rs`
    (`the_number_of_a_cancelled_point_out_is_refused_only_while_its_request_may_still_come`).

- **OA-IFC-032** Each side states to each neighbour what its own table holds of every flight it has bound (`HLD`): the flight
  by its GUFI and its identity; the holder, which is the facility that accepted the handoff until the owner is written after
  the accept, by the times of the sources, and from then on the owner (a restatement of the owner already held is no write);
  and the offer
  open between the two, which way, with the handoff's identity where there is one. It states it when it changes, when the link
  comes up, and again every 10 seconds (`STATE_EVERY_MS`), whatever it has stated before. The receiver compares each
  statement with its own table as it then is, unless a later one has come, by the count of the statements to that neighbour,
  which begins again after its last number. They agree when they name the same holder and the same offer; a side that does
  not hold the flight, or knows no owner for it, agrees with any holder but itself. A holder of no configured facility (OA-IFC-033)
  is stated as another, not as none, and told as `ELSEWHERE`, without its code: it disagrees with a statement that either of the two has the flight, and agrees with
  another and with a third facility named. With no holder on either side they agree while nobody has had the flight since the
  check of it began, by our table or the neighbour's statements; once somebody had, a side that holds it with no owner says it was let go of, and that
  is a difference (`HERE NO OWNER`). A flight that goes 38 seconds
  (`TELL_AFTER_MS`) without a statement that agrees is told to the controller, in words that say which facility each side
  believes has it, and is marked in doubt: `CHECK <flight>: <peer> SAYS <who>; HERE <who> - COORDINATE BY VOICE`, or
  `NO WORD FROM <peer>` when none came on this connection, or that the two show two different offers (message rows 823,
  824 and 778). It is told again every 60 seconds (`TELL_AGAIN_MS`) until one agrees, which takes off the mark the check set
  and never one a source of the table set. When more
  flights are due than the neighbour's share of the notices has room for, all are marked at once and those due longest are told
  first, the rest as room comes. A flight counts as told only by a notice that was kept until it was taken. A controller who
  settles it takes the mark off too, with or without a handoff to show, and is told again after 60 seconds if the two still
  differ. A flight the neighbour states and we have not bound is found by its GUFI, else by the whole of its identity,
  answered from our table and told by the same rule, and is
  stated by us too while it is in doubt here, so that the doubt can end; one not found, or ended, is stated as not held, and one that differs in
  one part of the identity from a flight of ours as held under another. Two GUFIs that are both there and differ are two flights,
  whatever they are called. A statement goes to the check of the bound flight it is about before that of one not bound,
  whatever name it carries. A flight not bound here that the neighbour states under another name with the same GUFI is the same flight, and its doubt
  goes on under the new name. A flight that ends here is stated as not held, though it is bound no longer, till the
  neighbour's answer to our latest statement agrees, a statement the neighbour makes by itself does,
  or our controller has been told; one that ends while the link is
  down is stated when it is back. With a neighbour that has said nothing of the flight it is told of once and stated on. At most 64
  ended flights are kept so for a neighbour (`MAX_BOUND`); past that the oldest is dropped, and told if it was not.
  The 38 and the 60 seconds count time in which the link was served: calls of the bridge more than 10 seconds apart, for a
  clock that stepped forward or a caller that was late, count as 10. They run on when a flight comes to be bound, and while the
  two last differed a check is kept though the neighbour states the flight no longer or the link is lost.
  A flight looked for by name is looked for in the whole table once for a statement that arrives, and once a tick for all of
  them together, however many there are. With the table full (8,192 flights) and eight neighbours, all 128 checks with each in
  doubt, a tick and a frame each take less than 100 milliseconds, as measured in release on a GitHub runner by
  `tools/oa-regional-session/tests/interfacility_load.rs`, which runs only by name.
  A neighbour's statements touch only the check with
  that neighbour, and nothing is stated or told on a link that is not up, which is told as a lost link (OA-IFC-023).
  - **Source.** Ours. The 38 seconds are every send of an exchange in good order (three waits of 6 seconds, OA-IFC-011 and
    OA-IFC-012), in which the two tables differ rightly, and two intervals: the last statement that agreed may be one old when
    the exchange begins, and the first after it ends may be lost. They are inside the 60 seconds in which a failure of the
    interface must be found (NAS-IC-82422100 3.2.2.2).
  - **Our own choice.** The interval and the 60 seconds. With 64 flights bound a link carries 6.4 statements a second each
    way, about 170 bytes each and one kilobyte a second; with 8 neighbours a facility sends 51 a second, about 9 kilobytes.
    With 8 neighbours a share is 4 notices, so with the notices taken every second all 64 flights of a neighbour that come to
    differ at once are named within 16 seconds of being due, 54 after they differ; with one neighbour, within 2 of being due.
  - **Residual risk.** Two facilities can differ for 38 seconds, and for 60 more after another difference has just been told
    or settled, before a controller is told; for up to twice that while a stepped-back clock is caught up (OA-IFC-031). The
    naming of many flights takes longer when the notices are taken less often than every second, when the neighbour states as many
    again that are not bound here, or while other notices of that neighbour fill its share. A
    flight neither side has bound is not checked. A flight one of us has given to a third facility reads as a difference
    until the neighbour's own sources say so. A flight with no owner known on one side agrees with the other holding it. A
    neighbour that does not make these statements, as a real one would not, is told of for every flight. A flight held under
    another identity in more than one part is stated as not held. A mark that stands when a facility restarts stays until its
    controller settles it or a source writes the handoff: the new start does not know whose it is. Point-outs are not stated.
    Two sides that both say another may mean two different facilities, which is not found. That a flight was let go of is
    known only to a side that saw or heard of its holder since it was bound there: after a restart it is learned again only
    from the other side. A flight neither side has bound any more is not checked: what the neighbour's sources write of it after
    it has agreed that we do not hold it is not found. A facility that restarts does not know of the flights that ended before it.
    A neighbour that holds a flight that ended here with no owner, and heard of one, states that it was let go of, which is told as a difference.
    A caller that is always more than 10 seconds late has every time here longer by as much.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `crates/oa-ifc/tests/holding.rs`
    (`two_statements_agree_only_when_nobody_and_no_two_are_thought_to_have_the_flight`,
    `an_offer_shown_by_one_side_or_two_different_offers_do_not_agree`,
    `the_times_of_the_check_follow_from_the_times_of_the_exchange`,
    `the_notice_says_which_facility_each_side_believes_has_the_flight`);
    `crates/oa-ifc/tests/link.rs` (`a_statement_is_outside_the_numbered_exchanges_and_is_given_to_the_caller`);
    `tools/oa-regional-session/tests/interfacility_findings.rs`
    (`a_handoff_in_the_table_that_no_exchange_explains_is_doubted_and_told_once`,
    `settling_takes_the_mark_off_a_flight_with_no_handoff`,
    `a_neighbour_that_agrees_does_not_end_the_doubt_about_another`,
    `a_neighbour_that_states_nothing_of_a_flight_is_told_of`,
    `a_flight_bound_on_one_side_only_is_compared_all_the_same`,
    `a_statement_overtaken_by_a_later_one_is_not_taken_for_the_present`,
    `a_doubt_about_a_flight_not_bound_here_ends_when_the_two_agree`,
    `a_flight_stated_with_no_gufi_is_found_only_by_the_whole_of_its_identity`,
    `each_bound_flight_is_stated_once_in_the_interval_and_no_oftener`);
    `tools/oa-regional-session/tests/interfacility_findings/notices.rs`
    (`every_flight_that_differs_is_named_the_longest_untold_first`,
    `a_telling_pushed_out_before_it_was_taken_is_made_again`,
    `a_neighbour_silent_on_a_new_connection_has_its_time_before_it_is_told_of_again`);
    `tools/oa-regional-session/tests/interfacility_findings/statements.rs`
    (`the_statements_to_a_neighbour_are_counted_apart_from_those_to_another`,
    `a_statement_after_the_last_number_of_the_count_is_later_than_the_one_before`,
    `a_neighbour_that_agrees_does_not_take_off_a_mark_a_source_set`);
    `tools/oa-regional-session/src/interfacility/find_tests.rs` (`the_flights_found_together_are_those_found_one_by_one`);
    `tools/oa-regional-session/tests/interfacility_findings/clock.rs`
    (`a_clock_that_steps_forward_on_one_side_tells_of_nothing`,
    `calls_that_come_late_tell_of_nothing`,
    `a_difference_is_told_in_its_time_though_the_clock_steps`,
    `a_silence_is_told_though_every_call_comes_late`,
    `binding_a_flight_does_not_start_its_time_again`,
    `a_difference_from_before_the_link_was_lost_is_told_when_it_is_back`);
    `tools/oa-regional-session/tests/interfacility_findings/ended.rs`
    (`a_flight_that_ended_here_and_is_ours_there_is_told_on_both_sides`,
    `a_flight_that_ended_here_is_stated_till_the_neighbour_has_agreed`,
    `a_flight_that_ended_here_is_stated_till_the_neighbour_states_what_agrees`,
    `an_answer_from_before_a_flight_ended_does_not_end_its_check`,
    `a_difference_over_an_ended_flight_that_is_settled_in_time_is_not_told`,
    `a_flight_that_ended_here_is_told_though_the_neighbour_told_first_and_started_again`,
    `a_doubt_about_a_flight_not_bound_ends_though_the_flight_was_amended`,
    `a_flight_that_ended_while_the_link_was_down_is_stated_when_it_is_back`,
    `a_flight_that_ended_here_is_told_once_with_a_neighbour_that_never_spoke_of_it`,
    `past_the_room_for_ended_flights_the_oldest_is_told_and_dropped`);
    `tools/oa-regional-session/tests/interfacility_findings/codes.rs`
    (`an_owner_written_after_an_accept_is_the_one_that_has_the_flight`,
    `no_owner_on_either_side_is_told_only_when_somebody_had_the_flight`,
    `a_flight_with_another_gufi_is_another_flight_and_not_held_under_another_identity`,
    `a_statement_goes_to_the_bound_check_of_the_flight_whatever_name_it_carries`).

- **OA-IFC-033** Our facility and each neighbour are configured with the designator the link uses (`KZDC`) and with every code
  the flight feed uses for the facility (`ZDC`), one to four letters or digits. Neither is made from the other. A unit of the
  flight table or of the point-out book belongs to the facility that has its first four bytes as its designator (what the bridge
  writes) or as a code (what the feed writes), whatever the sector; to another facility when nobody configured has them; and
  to nobody when the unit is not there. One function reads this (`Interfacility::facility`), and who holds a flight, whether a
  handoff or a point-out is between us and a neighbour, and whose offer is taken are all asked of it. A facility with no code,
  or with something that is no code, is refused at the start, and so is a designator or a code that stands for a facility
  already; the text names it and says what is wrong (message rows 832 to 834). A handoff with a neighbour whose receiving facility is written as the owner
  after it ends there, though the flight table, which knows no facilities, ends it only for the very unit (OA-FLT-010).
  - **Source.** Ours. The feed's units are those of the SFDPS record (OA-FLT-017): `ZAN` is the facility `PAZA`, and a TRACON
    has a code of three characters that is no designator, so no rule makes one from the other.
  - **Our own choice.** A configuration that names no feed code is refused, not run with the comparison off: it would call every
    owner the feed writes another facility and tell of every flight.
  - **Residual risk.** A code left out of the configuration makes its flights another facility's: they are told as a difference,
    not hidden, unless the neighbour leaves it out too. The bridge writes the designator, so the feed's own events of a
    handoff the bridge has entered are refused by the table as another unit's, until the feed writes the owner. A handoff
    ended because its receiver became the owner in other bytes is counted by the table as failed, not as completed. No
    program has an option for these codes yet: they are given by the caller of the bridge.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_findings/codes.rs`
    (`a_facility_with_no_feed_code_or_one_used_twice_is_refused_at_the_start`,
    `a_flight_the_feed_owns_is_handed_over_and_back_with_nothing_told`,
    `an_owner_no_code_is_configured_for_is_another_facility_and_not_none`,
    `a_point_out_is_cancelled_though_the_owner_was_written_in_another_code_since`).

- **OA-IFC-034** In a session the exchange with the neighbours is an input of the log (record kind 61): the facilities and the
  number of the start, each link asked to open or closed, each frame received, the time given to the bridge, and another
  engine taking over. Each is logged before the bridge acts on it, and the bridge writes the session's own flight table and
  point-out book. The evidence of each record holds the digest of the frames it wants sent and of the notices for our
  controller, so a replay of the log makes the same flights, notices and frames, byte for byte, and `--check-evidence`
  compares them. A frame is given to the wire only when the record it came from is on disk. A script's log syncs in
  the step, so a script has the same exchange each time it is run. In a cutoff the step comes first,
  then at most 128 frames that have arrived, one from each neighbour in turn, then the time; 256 frames of a neighbour wait at
  the most, and one more is dropped and counted (all ours). An offer or a point-out request for a flight not bound yet is looked for in the table by
  its whole identity and binds it. When another engine takes over, its number is new, each link is new, what was open is ended, told and in doubt as for a
  lost link, and the checks and the marks stay; each link is shown as lost till it is up again. A restart from the log, a standby's
  too, logs this before its first cutoff. With no neighbour configured there is no record and no bridge. A scripted session and a
  training session of the console take a simulated neighbour with `--simulated-neighbour OURS=CODE,THEIRS=CODE`; a live
  session at a display refuses it, and so do a script with no input log and a replay, which has the neighbour in its log.
  - **Source.** Ours. The order log, then act is that of every input of the session (OA-REG-116 for the entries).
  - **Our own choice.** The frames come after the step of their cutoff, for the flight table refuses an event older than the
    last it took; what a frame changed is in the picture of the next cutoff. A dropped frame is not asked for: an exchange is sent
    again (OA-IFC-012) and a statement is made again (OA-IFC-032).
  - **Measured** (release, on a machine of the CI, 8,192 flights and 8 neighbours). With 128 checks in doubt for each neighbour, the 128
    costliest frames of a second took 68 ms and a tick 17 ms, the longest of 60 seconds; a cutoff takes no more than that.
    With every neighbour asking about flights we do not hold, the longest of 40 full cutoffs took 31 ms, the log's evidence included.
  - **Residual risk.** A standby that takes
    a session over (OA-REG-138) does not ask the links to open: they stay shown as lost, and the exchange stops there. A log that stops, for a full disk say, lets no more frames out: the links are lost and told.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_session.rs`
    (`a_session_made_again_from_its_log_has_the_same_exchange_byte_for_byte`,
    `an_exchange_taken_over_by_a_standby_has_no_link_of_the_engine_before`,
    `an_input_of_the_exchange_is_refused_in_a_session_with_no_neighbour`,
    `a_neighbour_that_floods_the_exchange_takes_no_turn_of_another_and_a_cutoff_takes_a_stated_number`,
    `a_frame_of_the_exchange_goes_out_only_when_its_record_is_on_disk`,
    `each_input_of_the_exchange_is_read_back_as_it_was_logged`);
    `tools/oa-regional-session/tests/operator_neighbour.rs`
    (`a_console_with_a_simulated_neighbour_logs_the_exchange_and_its_log_replays`,
    `a_simulated_exchange_is_refused_at_a_display_without_a_log_and_in_a_replay`).

- **OA-IFC-035** Our controller offers a flight to a neighbour, accepts or takes back a handoff, asks for a point-out, cancels it, and
  approves or refuses the neighbour's, with `NBR FACILITY` and `HANDOFF [SECTOR]`, `ACCEPT`, `RETRACT`, `POINTOUT [SECTOR]`, `CANCEL`,
  `APPROVE` or `REFUSE`, about the selected flight, or with request 150 of a display. Each is an `NBR-V1` record of the entry chain, and is
  made only when that record is on the chain: in a session that defers its records the row says RECORDING till then, and an entry whose
  record is lost is refused. Entries to neighbours wait one behind another. What an entry sends goes out with the next input of the
  exchange, once that is on disk (OA-IFC-034). An entry is checked when it is made and again when its record is written: the neighbour's
  link is up, the flight is live under the callsign the controller saw, our facility has it for an offer, a point-out or the end of one,
  and the exchange it speaks of is open or, for a new one, is not. One that fails is refused with the reason, and the refusal is
  recorded. A flight that a position has is offered, pointed out and taken back by that position only. The flights of our positions are
  our facility's. A handoff and a point-out carry the place and the reported altitude the controller's frame had; with no reported
  altitude they are refused. An accept is shown as pending till the owner answers (OA-IFC-016).
  An entry that waits when its engine dies is refused by the engine that goes on, or tried and refused for the lost link, and
  is never made a second time (OA-REG-139).
  - **Source.** Ours; that an entry is recorded before it takes effect is OA-REG-116.
  - **Our own choice.** The words, and that a flight the feed gives to our facility and to no position may be entered by any position.
  - **Residual risk.** A handoff a neighbour gives us is our facility's and no position's: which position has it is not kept. No entry
    sends a plan. An entry goes out a second or two after it is made, as the exchange has a turn each cutoff. A refusal the console or a display is shown at once
    has a second record, the console's own refusal record, beside the `NBR-V1` one. An entry that waited when its engine
    died is refused in the log and on the chain, and the engine that goes on says so under its number for its first 10 s (OA-REG-139).
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_session.rs`
    (`an_entry_to_a_neighbour_goes_out_only_when_its_record_is_on_the_chain`,
    `an_entry_that_can_no_longer_be_made_when_its_record_is_written_is_refused`,
    `an_entry_to_a_neighbour_that_cannot_be_made_is_refused_and_recorded`,
    `a_second_entry_to_a_neighbour_waits_behind_the_first`); `tools/oa-regional-session/src/operator_served_tests.rs`
    (`a_display_hands_a_flight_to_the_neighbour`,
    `a_standby_makes_no_entry_to_a_neighbour_that_waited_and_records_that`);
    `tools/oa-regional-session/tests/operator_neighbour.rs`
    (`a_controller_of_the_console_hands_a_flight_to_the_neighbour`).

- **OA-IFC-036** What the exchange has for the controller (OA-IFC-021, OA-IFC-032) is a required status of the presentation
  frame, kind 31, from the first frame after it came until it is two minutes old (`NOTICE_STANDS_NS`). The newest four are
  written, newest first; when more stand, the newest three and how many more there are (message 866). They are the last statuses
  of the frame, so they take no banner line from a lost feed or a frozen picture. They are made by the logged input, so a
  replay has the same frames. The reference display draws each as a banner line.
  - **Source.** JO 7110.65BB 5-4-5 and 5-4-7: the controller goes to voice when the automated coordination does not stand,
    which takes being told.
  - **Our own choice.** The two minutes, the four places and that no entry clears one.
  - **Residual risk.** A controller who does not look for two minutes misses the words; the flight's own `HANDOFF ?` stays until
    it is settled (OA-IFC-031), but an ended point-out or a refused plan leaves no mark. Every position reads the notices of all.
    Past 999 standing notices the count stays at its most.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/src/interfacility/strip.rs`
    (`the_newest_notices_stand_for_two_minutes_and_the_rest_are_counted`,
    `a_flood_of_notices_keeps_the_newest_in_the_room_there_is`);
    `tools/oa-regional-session/tests/interfacility_session.rs`
    (`a_handoff_the_lost_link_ended_is_told_on_the_frame_for_two_minutes`).

- **OA-IFC-037** A session of the console may have another engine of the same host for its neighbour, with `--neighbour
  OURS=CODE,THEIRS=CODE,DIRECTORY`. Each engine reads a datagram socket of the local system in the folder `neighbours` of that directory, named by its
  facility (`KZMP.sock`), and sends to the other's; a datagram is one frame of the exchange. The folder is made if
  it is not there and is its owner's alone from then on; one another user made is refused, and so is the socket of an engine that lives. What a dead engine
  left is replaced. The session starts with nobody at the other end, and the link opens when somebody is. Nothing waits for the
  neighbour: what arrived is taken at the cutoff, 256 frames at the most, a frame the system has no room for goes at the next, 256
  waiting at the most, and one that is lost is sent again by the link (OA-IFC-012). A training session refuses it, and so do a session
  with no input log and a replay.
  - **Source.** Ours.
  - **Our own choice.** Datagrams of the local system: they keep their order and their bounds, and no neighbour that hangs can
    hold a cutoff. The access to the folder is what says who the neighbour is.
  - **Residual risk.** Whatever runs as the same user can speak as the neighbour, and the directory given must be one that no
    other user may write to. No test has a folder of another user. Two facilities on two hosts cannot use it: a wire
    between hosts must say who is at the other end, and how is not decided. A script on a recording may be given a live engine for
    its neighbour, which would be told of old traffic; the record of its start says it had one. A frame lost past the room there is, is not counted.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/interfacility_wire.rs`
    (`frames_arrive_whole_and_in_order_though_the_system_has_room_for_few`,
    `a_neighbour_that_does_not_read_costs_a_stated_number_of_frames`,
    `a_socket_is_taken_from_a_dead_engine_and_never_from_one_that_lives`,
    `a_flight_is_handed_from_one_engine_to_another_over_the_wire`);
    `tools/oa-regional-session/tests/operator_neighbour.rs`
    (`a_console_with_another_engine_for_a_neighbour_sends_to_its_socket_and_its_log_replays`).

- **OA-IFC-038** A session of the console with a neighbour writes, as it closes, one row a neighbour on the terminal and
  in the operator journal (`NEIGHBOUR_COUNTS`, the neighbour's name, then `name=value`): the link's
  `coordination_peer_state_differs`, `exchanges_rejected`, `exchanges_failed_no_answer`, `exchanges_failed_link_lost`
  and `lost`. A session with no neighbour writes none. The counts are from the start of the session; they are part of its
  saved state, and an engine that takes the session over goes on from them on its new links.
  - **Our own choice.** The counts that field monitoring names, at the close and not as they change.
  - **Residual risk.** A session that does not come to its close writes no row; its log, replayed, counts the same. A
    full journal takes no row, and the terminal has it.
  - **Hazard.** `HZ-COORDINATION-001`.
  - **Tests.** `tools/oa-regional-session/tests/operator_neighbour.rs`
    (`a_controller_of_the_console_hands_a_flight_to_the_neighbour`), `src/interfacility/state_tests.rs`,
    `tests/interfacility_session.rs` (`a_session_made_again_from_its_log_has_the_same_exchange_byte_for_byte`).
