//! Controller selection and intent queue: identity evidence, visible refusals, and fixed bounds.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_display::font::text_block_bounds_px;
use oa_display::interaction::*;
use oa_display::list::{list_new, push_rect, DisplayError, ListCaps};
use oa_display::palette::BACKGROUND;
use oa_display::project::projection_new;
use oa_display::status_strip::{regional_status_plan, StatusStripRow};

fn identity(address: u32, seed: u8) -> FlightIdentity {
    FlightIdentity {
        gufi: [seed; 16],
        aircraft_address: address,
        centre: [seed.wrapping_add(1); 4],
        plan_id: [seed.wrapping_add(2); 12],
    }
}

fn view(key: FlightIdentity, generation: u32) -> TargetView {
    TargetView {
        address: key.aircraft_address,
        generation,
        identity_claims: 1,
        identity_present: 1,
        reserved: 0,
        identity: key,
    }
}

// REQ: OA-UI-002, OA-UI-004, OA-UI-005, OA-UI-007, OA-UI-013
#[test]
fn separate_flights_bind_only_by_full_identity() {
    let first = identity(0x123456, 1);
    let second = identity(0x654321, 2);
    let views = [view(first, 4), view(second, 9)];
    let mut state = interaction_new();

    assert_eq!(
        select_target(
            &mut state,
            &views,
            100,
            second.aircraft_address,
            9,
            Some(second)
        ),
        InteractionResult::Applied
    );
    assert_eq!(selected_address(&state), Some(second.aircraft_address));
    assert_eq!(selected_identity(&state), Some(second));
    assert_eq!(
        enqueue_intent(
            &mut state,
            &views,
            101,
            1,
            5_000_000,
            Intent::SetAssignedAltitude(12_000)
        ),
        InteractionResult::Applied
    );
    let command = next_intent(&state).unwrap();
    assert_eq!(command.identity, second);
    assert_eq!(command.source_view_sequence, 101);
    assert_eq!(command.target_generation, 9);
    assert_eq!(command.source_time_micros, 5_000_000);
    assert_eq!(command.intent, Intent::SetAssignedAltitude(12_000));
}

// REQ: OA-UI-007, OA-UI-008, OA-UI-018
#[test]
fn duplicate_address_and_identity_claims_are_visible_refusals() {
    let key = identity(0xAABBCC, 7);
    let duplicate_rows = [view(key, 1), view(key, 1)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(
            &mut state,
            &duplicate_rows,
            1,
            key.aircraft_address,
            1,
            Some(key)
        ),
        InteractionResult::Refused(Refusal::DuplicateAddress)
    );
    assert_eq!(last_refusal(&state), Some(Refusal::DuplicateAddress));

    let mut claimed_twice = view(key, 1);
    claimed_twice.identity_claims = 2;
    assert_eq!(
        select_target(
            &mut state,
            &[claimed_twice],
            2,
            key.aircraft_address,
            1,
            Some(key)
        ),
        InteractionResult::Refused(Refusal::IdentityAmbiguous)
    );
}

// REQ: OA-UI-004, OA-UI-006, OA-UI-009
#[test]
fn raw_track_selection_never_queues_control_and_clear_is_explicit() {
    let key = identity(0x123456, 4);
    let views = [view(key, 2)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &views, 1, key.aircraft_address, 2, None),
        InteractionResult::Applied
    );
    assert_eq!(selection_kind(&state), SelectionKind::RawTrack);
    assert_eq!(
        enqueue_intent(&mut state, &views, 2, 1, 2, Intent::TakeHandoff(77)),
        InteractionResult::Refused(Refusal::RawTrackOnly)
    );
    clear_selection(&mut state);
    assert_eq!(selection_kind(&state), SelectionKind::None);
}

// REQ: OA-UI-008, OA-UI-014, OA-UI-015
#[test]
fn stale_generation_and_backwards_input_sequence_are_refused() {
    let key = identity(0x101010, 3);
    let original = [view(key, 5)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(
            &mut state,
            &original,
            10,
            key.aircraft_address,
            5,
            Some(key)
        ),
        InteractionResult::Applied
    );
    let changed_generation = [view(key, 6)];
    assert_eq!(
        enqueue_intent(
            &mut state,
            &changed_generation,
            11,
            1,
            1,
            Intent::SetInterimAltitude(8_000)
        ),
        InteractionResult::Refused(Refusal::StaleGeneration)
    );
    assert_eq!(
        enqueue_intent(
            &mut state,
            &original,
            11,
            5,
            2,
            Intent::SetInterimAltitude(8_000)
        ),
        InteractionResult::Applied
    );
    assert_eq!(
        enqueue_intent(
            &mut state,
            &original,
            12,
            5,
            3,
            Intent::ClearInterimAltitude
        ),
        InteractionResult::Refused(Refusal::BackwardsSequence)
    );
}

// REQ: OA-UI-015, OA-UI-017
#[test]
fn address_reuse_cannot_retarget_a_queued_intent() {
    let original_key = identity(0xABCDEF, 1);
    let reused_key = identity(0xABCDEF, 9);
    let original = [view(original_key, 3)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(
            &mut state,
            &original,
            20,
            original_key.aircraft_address,
            3,
            Some(original_key)
        ),
        InteractionResult::Applied
    );
    assert_eq!(
        enqueue_intent(&mut state, &original, 21, 1, 1, Intent::OfferHandoff(42)),
        InteractionResult::Applied
    );

    assert_eq!(next_intent(&state).unwrap().identity, original_key);
    assert_eq!(
        preflight_oldest(&mut state, &[view(reused_key, 3)], 22),
        InteractionResult::Refused(Refusal::IdentityMismatch)
    );
    assert_eq!(next_intent(&state).unwrap().identity, original_key);
}

// REQ: OA-UI-012, OA-UI-014
#[test]
fn fixed_queue_overflow_is_counted_and_repeated_sequences_do_not_duplicate() {
    let key = identity(0x334455, 6);
    let views = [view(key, 8)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &views, 1, key.aircraft_address, 8, Some(key)),
        InteractionResult::Applied
    );
    for seq in 1..=COMMAND_CAPACITY as u32 {
        assert_eq!(
            enqueue_intent(
                &mut state,
                &views,
                seq + 1,
                seq,
                u64::from(seq),
                Intent::OfferHandoff(seq)
            ),
            InteractionResult::Applied
        );
    }
    assert_eq!(pending_count(&state), COMMAND_CAPACITY);
    assert_eq!(
        enqueue_intent(&mut state, &views, 100, 100, 100, Intent::CancelHandoff(1)),
        InteractionResult::Refused(Refusal::QueueFull)
    );
    assert_eq!(
        enqueue_intent(
            &mut state,
            &views,
            100,
            COMMAND_CAPACITY as u32,
            100,
            Intent::CancelHandoff(1)
        ),
        InteractionResult::Refused(Refusal::BackwardsSequence)
    );
    assert_eq!(pending_count(&state), COMMAND_CAPACITY);
}

// REQ: OA-UI-003
#[test]
fn view_work_cap_is_checked_before_inspection() {
    let key = identity(0x223344, 8);
    let rows = vec![view(key, 1); MAX_TARGET_VIEWS + 1];
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &rows, 1, key.aircraft_address, 1, Some(key)),
        InteractionResult::Refused(Refusal::ViewTooLarge)
    );
}

// REQ: OA-UI-003
#[test]
fn view_work_cap_admits_the_limit_and_refuses_one_past_it() {
    // The limit is the 12,288 tracks of the largest offline profile: a full set of distinct
    // rows is inspected whole, the last row is found, and one more row is refused unread.
    assert_eq!(MAX_TARGET_VIEWS, 12_288);
    let rows: Vec<TargetView> = (0..MAX_TARGET_VIEWS)
        .map(|i| view(identity(0x100000 + i as u32, 3), 1))
        .collect();
    let last = rows.last().unwrap().identity;
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &rows, 1, last.aircraft_address, 1, Some(last)),
        InteractionResult::Applied
    );
    let mut over = rows.clone();
    over.push(view(identity(0x300000, 3), 1));
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &over, 1, last.aircraft_address, 1, Some(last)),
        InteractionResult::Refused(Refusal::ViewTooLarge)
    );
}

// REQ: OA-UI-016
#[test]
fn completion_must_match_the_head_sequence() {
    let key = identity(0x445566, 5);
    let views = [view(key, 2)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &views, 1, key.aircraft_address, 2, Some(key)),
        InteractionResult::Applied
    );
    assert_eq!(
        enqueue_intent(&mut state, &views, 2, 7, 900, Intent::AcceptHandoff(31)),
        InteractionResult::Applied
    );
    assert_eq!(
        enqueue_intent(&mut state, &views, 1, 8, 901, Intent::CancelHandoff(31)),
        InteractionResult::Refused(Refusal::StaleView)
    );
    assert_eq!(
        complete_oldest(&mut state, 8, CommandOutcome::Accepted),
        InteractionResult::Refused(Refusal::CommandSequenceMismatch)
    );
    assert_eq!(next_intent(&state).unwrap().input_sequence, 7);
    assert_eq!(
        complete_oldest(&mut state, 7, CommandOutcome::Accepted),
        InteractionResult::Applied
    );
    assert_eq!(last_completed_sequence(&state), 7);
    assert_eq!(next_intent(&state), None);
}

#[test]
fn refused_sequence_can_be_retried_but_accepted_issue_time_cannot_go_backwards() {
    let key = identity(0x445567, 5);
    let views = [view(key, 2)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &views, 1, key.aircraft_address, 2, Some(key)),
        InteractionResult::Applied
    );
    assert_eq!(
        enqueue_intent(&mut state, &views, 0, 1, 100, Intent::AcceptHandoff(31)),
        InteractionResult::Refused(Refusal::StaleView)
    );
    assert_eq!(
        enqueue_intent(&mut state, &views, 2, 1, 100, Intent::AcceptHandoff(31)),
        InteractionResult::Applied
    );
    assert_eq!(
        enqueue_intent(&mut state, &views, 3, 2, 99, Intent::CancelHandoff(31)),
        InteractionResult::Refused(Refusal::BackwardsSourceTime)
    );
    assert_eq!(
        enqueue_intent(&mut state, &views, 3, 2, 101, Intent::CancelHandoff(31)),
        InteractionResult::Applied
    );
    assert_eq!(pending_count(&state), 2);
}

#[test]
fn completing_one_flight_does_not_retarget_the_next_queued_flight() {
    let first = identity(0x112233, 1);
    let second = identity(0x445566, 2);
    let first_view = [view(first, 4)];
    let second_view = [view(second, 9)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(
            &mut state,
            &first_view,
            1,
            first.aircraft_address,
            4,
            Some(first)
        ),
        InteractionResult::Applied
    );
    assert_eq!(
        enqueue_intent(&mut state, &first_view, 2, 1, 1, Intent::OfferHandoff(20)),
        InteractionResult::Applied
    );
    assert_eq!(
        select_target(
            &mut state,
            &second_view,
            3,
            second.aircraft_address,
            9,
            Some(second)
        ),
        InteractionResult::Applied
    );
    assert_eq!(
        enqueue_intent(&mut state, &second_view, 4, 2, 2, Intent::TakeHandoff(21)),
        InteractionResult::Applied
    );

    assert_eq!(
        complete_oldest(&mut state, 1, CommandOutcome::Accepted),
        InteractionResult::Applied
    );
    let next = next_intent(&state).unwrap();
    assert_eq!(next.identity, second);
    assert_eq!(next.input_sequence, 2);
    assert_eq!(
        preflight_oldest(&mut state, &second_view, 5),
        InteractionResult::Applied
    );
}

// REQ: OA-UI-001, OA-UI-010, OA-UI-011, OA-UI-013
#[test]
fn all_typed_intents_round_trip_and_replay_produces_identical_state() {
    let key = identity(0xabc123, 1);
    let views = [view(key, 4)];
    let intents = [
        Intent::SetAssignedAltitude(12000),
        Intent::ClearAssignedAltitude,
        Intent::SetInterimAltitude(10000),
        Intent::ClearInterimAltitude,
        Intent::OfferHandoff(42),
        Intent::AcceptHandoff(43),
        Intent::TakeHandoff(44),
        Intent::CancelHandoff(45),
        Intent::UndoLast,
    ];
    let mut first = interaction_new();
    let mut second = interaction_new();
    for state in [&mut first, &mut second] {
        assert_eq!(
            select_target(state, &views, 7, key.aircraft_address, 4, Some(key)),
            InteractionResult::Applied
        );
        for (index, intent) in intents.iter().enumerate() {
            let sequence = u32::try_from(index + 1).unwrap();
            assert_eq!(
                enqueue_intent(state, &views, 7, sequence, u64::from(sequence), *intent),
                InteractionResult::Applied
            );
            let captured = next_intent(state).unwrap();
            assert_eq!(captured.identity, key);
            assert_eq!(captured.intent, *intent);
            assert_eq!(captured.source_view_sequence, 7);
            assert_eq!(captured.target_generation, 4);
            assert_eq!(captured.source_time_micros, u64::from(sequence));
            assert_eq!(
                complete_oldest(state, sequence, CommandOutcome::Accepted),
                InteractionResult::Applied
            );
        }
    }
    assert_eq!(first, second);
}

fn display_caps(texts: usize, text_bytes: usize) -> ListCaps {
    ListCaps {
        lines: 0,
        rects: 4,
        circles: 0,
        polylines: 0,
        poly_vertices: 0,
        texts,
        text_bytes,
    }
}

fn projection(width: u32, height: u32) -> oa_display::project::Projection {
    projection_new(420_000_000, -880_000_000, 100.0, width, height, 104).unwrap()
}

fn selected_interaction() -> InteractionState {
    let key = identity(0x123456, 3);
    let views = [view(key, 4)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &views, 1, key.aircraft_address, 4, Some(key)),
        InteractionResult::Applied
    );
    assert_eq!(
        enqueue_intent(
            &mut state,
            &views,
            2,
            1,
            10,
            Intent::SetAssignedAltitude(12_000)
        ),
        InteractionResult::Applied
    );
    state
}

// Mutations killed: selection_width_chars returns zero or one instead of the full selected line.
// REQ: OA-UI-018, OA-UI-019
#[test]
fn interaction_text_uses_pixel_coordinates_and_follows_the_legend() {
    let state = selected_interaction();
    let proj = projection(640, 400);
    let mut list = list_new(display_caps(2, 128)).unwrap();
    present_interaction(&state, &mut list, &proj).unwrap();
    assert!(list.texts.x[0] > 320 * 16);
    assert_eq!(list.texts.x[0], list.texts.x[1]);
    assert_eq!(list.texts.y, [(104 + 10) * 16, (104 + 10 + 14) * 16]);
    assert_eq!(list.texts.layer, [LAYER_INTERACTION, LAYER_INTERACTION]);
    let start = usize::try_from(list.texts.start[0]).unwrap();
    let end = start + usize::try_from(list.texts.len[0]).unwrap();
    assert_eq!(list.text.get(start..end), Some("SELECT FLT 123456"));
    assert_eq!(list.texts.x[0], 426 * 16);
    let bounds = text_block_bounds_px(
        (list.texts.x[0], list.texts.y[0]),
        list.texts.size[0],
        list.texts.align[0],
        17,
        1,
        14,
    );
    assert_eq!(
        (bounds.x0, bounds.y0, bounds.x1, bounds.y1),
        (424, 112, 632, 131)
    );
}

// REQ: OA-UI-019, OA-UI-020
#[test]
fn interaction_avoids_the_left_safety_panel_and_uses_bottom_fallbacks() {
    let state = selected_interaction();
    let proj = projection(640, 400);
    let mut left_panel = list_new(display_caps(2, 128)).unwrap();
    push_rect(
        &mut left_panel,
        (4 * 16, 108 * 16),
        (280 * 16, 220 * 16),
        BACKGROUND,
        14,
    )
    .unwrap();
    present_interaction(&state, &mut left_panel, &proj).unwrap();
    assert!(left_panel.texts.x[0] > 320 * 16);
    assert_eq!(left_panel.texts.y[0], 114 * 16);

    let mut full_width_panel = list_new(display_caps(2, 128)).unwrap();
    push_rect(
        &mut full_width_panel,
        (0, 108 * 16),
        (640 * 16, 220 * 16),
        BACKGROUND,
        14,
    )
    .unwrap();
    present_interaction(&state, &mut full_width_panel, &proj).unwrap();
    assert!(full_width_panel.texts.x[0] > 320 * 16);
    assert_eq!(full_width_panel.texts.y[0], (400 - 42 - 32) * 16);

    // Mutations killed: extent subtraction becomes addition, or subpixel multiplication becomes
    // addition/division. Outside panels must keep the candidate; exact-edge overlap moves it down.
    for (rect, expected_y) in [
        ((635 * 16, 120 * 16, 639 * 16, 130 * 16), 114 * 16),
        ((430 * 16, 147 * 16, 440 * 16, 150 * 16), 114 * 16),
        ((620 * 16, 120 * 16, 630 * 16, 130 * 16), 326 * 16),
        ((430 * 16, 135 * 16, 440 * 16, 140 * 16), 326 * 16),
    ] {
        let mut measured = list_new(display_caps(2, 128)).unwrap();
        push_rect(
            &mut measured,
            (rect.0, rect.1),
            (rect.2, rect.3),
            BACKGROUND,
            14,
        )
        .unwrap();
        present_interaction(&state, &mut measured, &proj).unwrap();
        assert_eq!(measured.texts.x[0], 426 * 16);
        assert_eq!(measured.texts.y[0], expected_y);
    }
}

// REQ: OA-UI-019, OA-UI-020
#[test]
fn interaction_refuses_when_higher_priority_panel_covers_all_positions() {
    let state = selected_interaction();
    let proj = projection(640, 400);
    let mut list = list_new(display_caps(2, 128)).unwrap();
    push_rect(
        &mut list,
        (0, 104 * 16),
        (640 * 16, 400 * 16),
        BACKGROUND,
        14,
    )
    .unwrap();
    let before = list.clone();
    assert!(matches!(
        present_interaction(&state, &mut list, &proj),
        Err(DisplayError::BadView(
            "no unobscured viewport position fits interaction status"
        ))
    ));
    assert_eq!(list, before);
}

// REQ: OA-UI-019
#[test]
fn narrow_and_short_viewports_refuse_without_mutating_the_list() {
    let state = selected_interaction();
    let mut list = list_new(display_caps(2, 128)).unwrap();
    let before = list.clone();
    assert!(matches!(
        present_interaction(&state, &mut list, &projection(120, 300)),
        Err(DisplayError::BadView(
            "frame is too narrow for interaction status"
        ))
    ));
    assert_eq!(list, before);
    assert!(matches!(
        present_interaction(&state, &mut list, &projection(640, 130)),
        Err(DisplayError::BadView(
            "no unobscured viewport position fits interaction status"
        ))
    ));
    assert_eq!(list, before);

    let exact_width = projection_new(420_000_000, -880_000_000, 100.0, 216, 400, 104).unwrap();
    let mut exact_width_list = list_new(display_caps(2, 128)).unwrap();
    present_interaction(&state, &mut exact_width_list, &exact_width).unwrap();
    assert_eq!(exact_width_list.texts.x[0], 2 * 16);
    let width_bounds = text_block_bounds_px(
        (exact_width_list.texts.x[0], exact_width_list.texts.y[0]),
        exact_width_list.texts.size[0],
        exact_width_list.texts.align[0],
        17,
        1,
        14,
    );
    assert_eq!(width_bounds.x0, 0);
    assert_eq!(width_bounds.x1, 208);

    let one_pixel_short = projection_new(420_000_000, -880_000_000, 100.0, 215, 400, 104).unwrap();
    let mut too_narrow = list_new(display_caps(2, 128)).unwrap();
    let before = too_narrow.clone();
    assert!(matches!(
        present_interaction(&state, &mut too_narrow, &one_pixel_short),
        Err(DisplayError::BadView(
            "frame is too narrow for interaction status"
        ))
    ));
    assert_eq!(too_narrow, before);
}

// Mutation: accepting one pixel below the shared padded minimum must fail without list mutation.
// REQ: OA-UI-019, OA-REG-020
#[test]
fn planned_minimum_height_fits_padded_selection_at_the_strip_boundary() {
    let plan = regional_status_plan().unwrap();
    let inset = plan.top_inset_px();
    let minimum = plan.minimum_frame_height_with_selection().unwrap();
    assert_eq!(inset, 284);
    assert_eq!(minimum, 360);
    let state = selected_interaction();
    let mut too_short = list_new(display_caps(2, 128)).unwrap();
    let before = too_short.clone();
    let short_projection =
        projection_new(420_000_000, -880_000_000, 100.0, 640, minimum - 1, inset).unwrap();
    assert!(matches!(
        present_interaction(&state, &mut too_short, &short_projection),
        Err(DisplayError::BadView(
            "no unobscured viewport position fits interaction status"
        ))
    ));
    assert_eq!(too_short, before);

    let mut list = list_new(display_caps(2, 128)).unwrap();
    let projection = projection_new(420_000_000, -880_000_000, 100.0, 640, minimum, inset).unwrap();
    present_interaction(&state, &mut list, &projection).unwrap();
    assert_eq!(list.texts.y[0], i32::try_from(inset + 2).unwrap() * 16);
    assert_eq!(list.texts.y[1], list.texts.y[0] + 14 * 16);

    let chars = usize::try_from(list.texts.len[0].max(list.texts.len[1]))
        .expect("bounded status text length fits usize");
    let padded_selection = text_block_bounds_px(
        (list.texts.x[0], list.texts.y[0]),
        list.texts.size[0],
        list.texts.align[0],
        chars,
        2,
        14,
    );
    let last_console = plan
        .row(StatusStripRow::Console(1))
        .unwrap()
        .reserved_bounds();
    assert!(padded_selection.y0 >= last_console.y1);
}

// REQ: OA-UI-012, OA-UI-019
#[test]
fn insufficient_or_damaged_text_capacity_refuses_before_list_mutation() {
    let state = selected_interaction();
    let proj = projection(640, 400);
    let mut too_small = list_new(display_caps(1, 128)).unwrap();
    let before = too_small.clone();
    assert!(matches!(
        present_interaction(&state, &mut too_small, &proj),
        Err(DisplayError::Full {
            table: "texts",
            capacity: 1
        })
    ));
    assert_eq!(too_small, before);

    let mut damaged = list_new(display_caps(2, 128)).unwrap();
    damaged.texts.colour.push(1);
    let before = damaged.clone();
    assert!(matches!(
        present_interaction(&state, &mut damaged, &proj),
        Err(DisplayError::BadView(
            "interaction display list text storage is inconsistent"
        ))
    ));
    assert_eq!(damaged, before);
}

fn preview(callsign: &str, prior: Prior, unit_name: &str, intent: Intent) -> String {
    let line = entry_preview(
        &PreviewInput {
            callsign,
            prior,
            unit_name,
        },
        intent,
    );
    oa_display::text::text_str(&line).to_owned()
}

// REQ: OA-UI-021
#[test]
fn preview_text_names_what_each_entry_will_do() {
    let alt = Prior::Altitude(24_000);
    assert_eq!(
        preview("AAL123", alt, "", Intent::SetAssignedAltitude(31_000)),
        "AAL123 ALT 240 -> 310"
    );
    assert_eq!(
        preview("AAL123", alt, "", Intent::ClearAssignedAltitude),
        "AAL123 ALT 240 -> NONE"
    );
    assert_eq!(
        preview(
            "AAL123",
            Prior::None,
            "",
            Intent::SetInterimAltitude(10_000)
        ),
        "AAL123 INT NONE -> 100"
    );
    assert_eq!(
        preview(
            "AAL123",
            Prior::Altitude(9_550),
            "",
            Intent::ClearInterimAltitude
        ),
        "AAL123 INT 9550FT -> NONE"
    );
    assert_eq!(
        preview("AAL123", Prior::None, "SECTOR2", Intent::OfferHandoff(2)),
        "AAL123 HO -> SECTOR2"
    );
    assert_eq!(
        preview(
            "AAL123",
            Prior::Unit(1),
            "SECTOR1",
            Intent::AcceptHandoff(2)
        ),
        "AAL123 ACCEPT FROM SECTOR1"
    );
    assert_eq!(
        preview("AAL123", Prior::Unit(1), "SECTOR1", Intent::TakeHandoff(2)),
        "AAL123 TAKE FROM SECTOR1"
    );
    assert_eq!(
        preview("AAL123", Prior::Unit(2), "", Intent::CancelHandoff(1)),
        "AAL123 HO CANCEL"
    );
}

// REQ: OA-UI-022
#[test]
fn a_take_needs_its_second_entry_and_expires_at_five_seconds_exactly() {
    let key = identity(0xabc123, 1);
    let mut state = interaction_new();
    assert_eq!(take_confirm(&mut state, 0), TakeConfirm::NoPending);

    take_arm(&mut state, key, 4, 2, 1_000_000);
    assert_eq!(take_pending(&state).map(|take| take.unit), Some(2));
    assert!(!take_expire(
        &mut state,
        1_000_000 + TAKE_CONFIRM_MICROS - 1
    ));
    match take_confirm(&mut state, 1_000_000 + TAKE_CONFIRM_MICROS - 1) {
        TakeConfirm::Confirmed(take) => {
            assert_eq!((take.identity, take.generation, take.unit), (key, 4, 2));
        }
        other => panic!("take inside its window must confirm, got {other:?}"),
    }
    assert_eq!(take_pending(&state), None, "a confirmed take is spent");

    take_arm(&mut state, key, 4, 2, 1_000_000);
    assert!(take_expire(&mut state, 1_000_000 + TAKE_CONFIRM_MICROS));
    assert_eq!(take_pending(&state), None);

    take_arm(&mut state, key, 4, 2, 1_000_000);
    assert!(matches!(
        take_confirm(&mut state, 1_000_000 + TAKE_CONFIRM_MICROS),
        TakeConfirm::Expired(take) if take.identity == key
    ));
    assert_eq!(take_confirm(&mut state, 1_000_000), TakeConfirm::NoPending);

    take_arm(&mut state, key, 4, 2, 1_000_000);
    take_cancel(&mut state);
    assert_eq!(take_pending(&state), None);
}

// REQ: OA-UI-022
#[test]
fn other_intents_never_wait_for_a_second_entry() {
    let key = identity(0xabc123, 1);
    let views = [view(key, 4)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &views, 1, key.aircraft_address, 4, Some(key)),
        InteractionResult::Applied
    );
    for (sequence, intent) in [
        Intent::SetAssignedAltitude(31_000),
        Intent::OfferHandoff(2),
        Intent::CancelHandoff(1),
        Intent::UndoLast,
    ]
    .into_iter()
    .enumerate()
    {
        let sequence = u32::try_from(sequence + 1).unwrap();
        assert_eq!(
            enqueue_intent(&mut state, &views, 1, sequence, 1, intent),
            InteractionResult::Applied
        );
        assert_eq!(take_pending(&state), None);
        assert_eq!(next_intent(&state).unwrap().intent, intent);
        complete_oldest(&mut state, sequence, CommandOutcome::Refused);
    }
}

// REQ: OA-UI-027
#[test]
fn the_prior_value_is_stored_with_the_entry_and_kept_for_undo() {
    let key = identity(0xabc123, 1);
    let views = [view(key, 4)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &views, 1, key.aircraft_address, 4, Some(key)),
        InteractionResult::Applied
    );
    assert_eq!(
        set_oldest_prior(&mut state, 1, Prior::Altitude(1)),
        InteractionResult::Refused(Refusal::NoPendingCommand)
    );
    assert_eq!(
        enqueue_intent(
            &mut state,
            &views,
            1,
            1,
            7_000_000,
            Intent::SetAssignedAltitude(31_000)
        ),
        InteractionResult::Applied
    );
    assert_eq!(next_intent(&state).unwrap().prior, Prior::None);
    assert_eq!(
        set_oldest_prior(&mut state, 9, Prior::Altitude(24_000)),
        InteractionResult::Refused(Refusal::CommandSequenceMismatch)
    );
    assert_eq!(
        set_oldest_prior(&mut state, 1, Prior::Altitude(24_000)),
        InteractionResult::Applied
    );
    assert_eq!(next_intent(&state).unwrap().prior, Prior::Altitude(24_000));

    assert_eq!(
        undo_record(&state),
        None,
        "nothing is undoable until accepted"
    );
    assert_eq!(
        complete_oldest(&mut state, 1, CommandOutcome::Accepted),
        InteractionResult::Applied
    );
    note_undo_context(&mut state, 1, 1, 99);
    let record = undo_record(&state).unwrap();
    assert_eq!(record.identity, key);
    assert_eq!(record.intent, Intent::SetAssignedAltitude(31_000));
    assert_eq!(record.prior, Prior::Altitude(24_000));
    assert_eq!((record.actor_unit, record.evidence), (1, 99));
    assert_eq!(record.time_micros, 7_000_000);

    // A refused entry leaves the record; a later accepted entry replaces it; an accepted undo
    // spends it.
    assert_eq!(
        enqueue_intent(
            &mut state,
            &views,
            1,
            2,
            8_000_000,
            Intent::ClearAssignedAltitude
        ),
        InteractionResult::Applied
    );
    complete_oldest(&mut state, 2, CommandOutcome::Refused);
    assert_eq!(undo_record(&state).unwrap().input_sequence, 1);
    assert_eq!(
        enqueue_intent(&mut state, &views, 1, 3, 9_000_000, Intent::UndoLast),
        InteractionResult::Applied
    );
    complete_oldest(&mut state, 3, CommandOutcome::Accepted);
    assert_eq!(undo_record(&state), None);
}

// REQ: OA-UI-021
#[test]
fn preview_prints_the_sign_only_for_a_negative_altitude() {
    let line = |feet: i32| {
        preview(
            "AAL123",
            Prior::Altitude(feet),
            "",
            Intent::ClearAssignedAltitude,
        )
    };
    assert_eq!(line(-100), "AAL123 ALT -1 -> NONE");
    assert_eq!(line(-150), "AAL123 ALT -150FT -> NONE");
    assert_eq!(line(0), "AAL123 ALT 0 -> NONE");
    assert_eq!(line(100), "AAL123 ALT 1 -> NONE");
}

// REQ: OA-UI-023
#[test]
fn clearing_the_undo_context_spends_the_record() {
    let key = identity(0xabc123, 1);
    let views = [view(key, 4)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &views, 1, key.aircraft_address, 4, Some(key)),
        InteractionResult::Applied
    );
    assert_eq!(
        enqueue_intent(
            &mut state,
            &views,
            1,
            1,
            7_000_000,
            Intent::SetAssignedAltitude(31_000)
        ),
        InteractionResult::Applied
    );
    complete_oldest(&mut state, 1, CommandOutcome::Accepted);
    assert!(undo_record(&state).is_some());
    clear_undo(&mut state);
    assert_eq!(undo_record(&state), None);
}

fn two_queued() -> (InteractionState, FlightIdentity) {
    let key = identity(0x778899, 7);
    let views = [view(key, 2)];
    let mut state = interaction_new();
    assert_eq!(
        select_target(&mut state, &views, 1, key.aircraft_address, 2, Some(key)),
        InteractionResult::Applied
    );
    for (sequence, time, intent) in [
        (7, 900, Intent::AcceptHandoff(31)),
        (8, 901, Intent::CancelHandoff(31)),
    ] {
        assert_eq!(
            enqueue_intent(&mut state, &views, 2, sequence, time, intent),
            InteractionResult::Applied
        );
    }
    (state, key)
}

// Derivation: an entry that waits for its audit record leaves the queue at admission and is
// completed later. Detaching takes the oldest only, in order, and moves nothing the queue's
// outcome fields hold: no completion is recorded until the record is written.
// REQ: OA-UI-016
#[test]
fn detaching_the_oldest_takes_it_out_of_the_queue_and_records_no_outcome() {
    let (mut state, _) = two_queued();
    let completed = last_completed_sequence(&state);
    assert_eq!(detach_oldest(&mut state, 7), InteractionResult::Applied);
    assert_eq!(next_intent(&state).unwrap().input_sequence, 8);
    assert_eq!(last_completed_sequence(&state), completed);
    assert_eq!(undo_record(&state), None);
    assert_eq!(detach_oldest(&mut state, 8), InteractionResult::Applied);
    assert_eq!(next_intent(&state), None);
}

// Derivation: a wrong sequence, and an empty queue, are refused with their own reasons and change
// nothing: the queue keeps both commands in order.
// REQ: OA-UI-016
#[test]
fn detaching_a_command_that_is_not_the_head_or_from_an_empty_queue_is_refused_and_changes_nothing()
{
    let (mut state, _) = two_queued();
    assert_eq!(
        detach_oldest(&mut state, 8),
        InteractionResult::Refused(Refusal::CommandSequenceMismatch)
    );
    assert_eq!(next_intent(&state).unwrap().input_sequence, 7);
    let mut empty = interaction_new();
    assert_eq!(
        detach_oldest(&mut empty, 7),
        InteractionResult::Refused(Refusal::NoPendingCommand)
    );
}

// Derivation: completing a detached command gives its outcome as `complete_oldest` does for the
// head. An accepted entry leaves the record that undoes it, from the command as it was; a refused
// entry leaves the earlier one as it was; and no outcome that is not final is taken.
// REQ: OA-UI-016
#[test]
fn completing_a_detached_command_gives_its_outcome_and_leaves_the_undo_record_only_when_accepted() {
    let (mut state, key) = two_queued();
    let head = next_intent(&state).unwrap();
    assert_eq!(detach_oldest(&mut state, 7), InteractionResult::Applied);
    assert_eq!(
        complete_detached(&mut state, head, CommandOutcome::Pending),
        InteractionResult::Refused(Refusal::NoPendingCommand)
    );
    assert_eq!(undo_record(&state), None);
    assert_eq!(
        complete_detached(&mut state, head, CommandOutcome::Accepted),
        InteractionResult::Applied
    );
    assert_eq!(last_completed_sequence(&state), 7);
    let undo = undo_record(&state).expect("an accepted entry can be undone");
    assert_eq!(
        (undo.identity, undo.intent, undo.input_sequence),
        (key, Intent::AcceptHandoff(31), 7)
    );
    assert_eq!(next_intent(&state).unwrap().input_sequence, 8);

    let second = next_intent(&state).unwrap();
    assert_eq!(detach_oldest(&mut state, 8), InteractionResult::Applied);
    assert_eq!(
        complete_detached(&mut state, second, CommandOutcome::Refused),
        InteractionResult::Applied
    );
    assert_eq!(last_completed_sequence(&state), 8);
    assert_eq!(
        undo_record(&state),
        Some(undo),
        "a refused entry leaves the earlier undo as it was"
    );
}

// A training session's acceptances are a simulated neighbour's: with the flag set, an accepted
// acceptance leaves the record of the last entry, completed at once or after its record; without
// it, the acceptance is the last entry, as it always was.
// REQ: OA-TRN-014
#[test]
fn an_accept_kept_from_the_undo_record_leaves_the_entry_before_it() {
    let key = identity(0x445566, 5);
    let views = [view(key, 2)];
    for keeps in [false, true] {
        let mut state = interaction_new();
        if keeps {
            keep_undo_through_accept(&mut state);
        }
        select_target(&mut state, &views, 1, key.aircraft_address, 2, Some(key));
        enqueue_intent(
            &mut state,
            &views,
            2,
            7,
            900,
            Intent::SetAssignedAltitude(9_000),
        );
        complete_oldest(&mut state, 7, CommandOutcome::Accepted);
        enqueue_intent(&mut state, &views, 3, 8, 901, Intent::AcceptHandoff(31));
        let accept = next_intent(&state).unwrap();
        complete_oldest(&mut state, 8, CommandOutcome::Accepted);
        let expected = if keeps { 7 } else { 8 };
        assert_eq!(undo_record(&state).unwrap().input_sequence, expected);
        complete_detached(&mut state, accept, CommandOutcome::Accepted);
        assert_eq!(undo_record(&state).unwrap().input_sequence, expected);
    }
}
