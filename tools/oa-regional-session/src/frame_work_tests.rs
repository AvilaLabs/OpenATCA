#![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]

use super::*;

const NON_SAFETY: [FrameWork; 8] = [
    FrameWork::RateStats,
    FrameWork::TrackCounts,
    FrameWork::CaOnset,
    FrameWork::ScaleMeasure,
    FrameWork::IdentityMeasure,
    FrameWork::AdsbCheck,
    FrameWork::QuarantineRecords,
    FrameWork::ConflictProbe,
];

const BATTERY: Power = Power {
    on_mains: false,
    runtime_left_s: 5_400,
};

/// The text of a source file before its first test module.
fn code_of(text: &str) -> &str {
    text.split("\n#[cfg(test)]\nmod ").next().unwrap()
}

fn run_frame(state: &mut FrameWorkState) -> Vec<FrameWork> {
    state.begin_frame();
    NON_SAFETY
        .iter()
        .copied()
        .filter(|work| !state.admit(*work))
        .collect()
}

// REQ: OA-REG-117
#[test]
fn every_piece_is_in_the_list_once_and_has_one_class() {
    assert_eq!(ALL.len(), WORK_COUNT);
    for (at, work) in ALL.iter().enumerate() {
        assert_eq!(work.index(), at, "{work:?} is out of place in the list");
    }
    let mut seen: Vec<_> = ALL.to_vec();
    seen.sort();
    seen.dedup();
    assert_eq!(seen.len(), WORK_COUNT);
    let non_safety: Vec<_> = ALL
        .iter()
        .copied()
        .filter(|work| work.class() == WorkClass::NonSafety)
        .collect();
    assert_eq!(non_safety, NON_SAFETY);
}

// REQ: OA-REG-117
#[test]
fn a_safety_piece_has_no_rank_and_a_non_safety_piece_has_one_of_the_four_in_the_order_given() {
    for work in ALL {
        match work.class() {
            WorkClass::Safety => assert_eq!(work.rank(), None, "{work:?}"),
            WorkClass::NonSafety => assert!(
                work.rank().is_some_and(|r| usize::from(r) < SHED_RANKS),
                "{work:?}"
            ),
        }
    }
    let ranks: Vec<u8> = NON_SAFETY.iter().map(|w| w.rank().unwrap()).collect();
    assert_eq!(ranks, [0, 0, 0, 0, 0, 1, 2, 3]);
    assert_eq!(RANK_NAMES, ["STATS", "ADSB", "QUAR", "PROBE"]);
    // The nets and the things they hand the controller are on the safety side.
    for work in [
        FrameWork::ConflictAlert,
        FrameWork::Msaw,
        FrameWork::AreaProximity,
        FrameWork::FinalMonitor,
        FrameWork::Crda,
        FrameWork::WakeCue,
        FrameWork::AuralAlerts,
        FrameWork::Refusals,
        FrameWork::InputLog,
        FrameWork::FrameArchive,
        FrameWork::LiveView,
        FrameWork::ScopeBuild,
        FrameWork::FrameAssembly,
    ] {
        assert_eq!(work.class(), WorkClass::Safety, "{work:?}");
    }
}

// REQ: OA-REG-118
#[test]
fn on_mains_nothing_is_skipped_and_on_battery_every_non_safety_piece_and_no_safety_piece_is() {
    let mut state = FrameWorkState::default();
    assert!(run_frame(&mut state).is_empty());
    assert_eq!(state.frame_record(), FrameShed::NONE);
    state.set_power(BATTERY);
    state.begin_frame();
    for work in ALL {
        let admitted = state.admit(work);
        assert_eq!(
            admitted,
            work.class() == WorkClass::Safety,
            "{work:?} on battery"
        );
    }
    let record = state.frame_record();
    for work in NON_SAFETY {
        assert!(record.was_skipped(work), "{work:?}");
        assert_eq!(record.total(work), 1);
    }
    for work in ALL.iter().filter(|w| w.class() == WorkClass::Safety) {
        assert!(!record.was_skipped(*work), "{work:?}");
        assert_eq!(record.total(*work), 0);
    }
}

// REQ: OA-REG-118
#[test]
fn mains_returning_restores_every_piece_at_the_next_frame() {
    let mut state = FrameWorkState::default();
    state.set_power(BATTERY);
    assert_eq!(run_frame(&mut state).len(), NON_SAFETY.len());
    state.set_power(MAINS);
    assert!(run_frame(&mut state).is_empty());
    // The count of frames each piece was skipped in stays, and the frame itself says none.
    assert_eq!(state.frame_record().skipped, 0);
    assert_eq!(state.frame_record().total(FrameWork::ConflictProbe), 1);
}

// REQ: OA-REG-119
#[test]
fn late_frames_shed_one_more_rank_each_and_the_ranks_come_back_one_a_frame_once_it_is_cleared() {
    let mut state = FrameWorkState::default();
    let shed_ranks = |skipped: &[FrameWork]| {
        let mut ranks: Vec<u8> = skipped.iter().map(|w| w.rank().unwrap()).collect();
        ranks.sort_unstable();
        ranks.dedup();
        ranks
    };
    state.set_late(true);
    // The first late frame sheds the first rank; each further late frame one more.
    for expected in 1..=SHED_RANKS {
        let skipped = run_frame(&mut state);
        let want: Vec<u8> = (0..expected as u8).collect();
        assert_eq!(shed_ranks(&skipped), want, "late frame {expected}");
    }
    // At the last rank it stays: every rank is shed.
    assert_eq!(
        shed_ranks(&run_frame(&mut state)),
        (0..SHED_RANKS as u8).collect::<Vec<_>>()
    );
    // The notice cleared: one rank restored a frame, the last shed first.
    state.set_late(false);
    for expected in (0..SHED_RANKS).rev() {
        let skipped = run_frame(&mut state);
        let want: Vec<u8> = (0..expected as u8).collect();
        assert_eq!(shed_ranks(&skipped), want, "restoring to {expected}");
    }
    assert!(run_frame(&mut state).is_empty());
}

// REQ: OA-REG-119
#[test]
fn a_late_standing_notice_on_battery_adds_nothing_and_the_late_level_still_runs() {
    let mut state = FrameWorkState::default();
    state.set_power(BATTERY);
    state.set_late(true);
    assert_eq!(run_frame(&mut state).len(), NON_SAFETY.len());
    assert_eq!(state.late_level(), 1);
    state.set_power(MAINS);
    // Back on mains the late notice still stands: rank 0 and rank 1 only (level 2 now).
    let skipped = run_frame(&mut state);
    assert!(skipped.iter().all(|w| w.rank().unwrap() < 2));
    assert!(skipped.contains(&FrameWork::AdsbCheck));
}

// REQ: OA-REG-120
#[test]
fn the_status_names_the_ranks_shed_and_the_minutes_left() {
    let mut state = FrameWorkState::default();
    assert_eq!(state.status(), None);
    state.set_power(BATTERY);
    let (subject, text) = state.status().unwrap();
    assert_eq!(subject, SUBJECT_BATTERY);
    assert_eq!(text, "ON BATTERY 90 MIN, SHED: STATS ADSB QUAR PROBE");
    state.set_power(Power {
        on_mains: false,
        runtime_left_s: 1,
    });
    assert_eq!(
        state.status().unwrap().1,
        "ON BATTERY, UNDER 1 MIN, SHED: STATS ADSB QUAR PROBE"
    );
    state.set_power(Power {
        on_mains: false,
        runtime_left_s: 0,
    });
    assert_eq!(
        state.status().unwrap().1,
        "ON BATTERY, RUNTIME UNKNOWN, SHED: STATS ADSB QUAR PROBE"
    );
    state.set_power(MAINS);
    state.set_late(true);
    // The first three late frames shed the ranks no controller sees go, and say nothing.
    for _ in 0..LATE_VISIBLE_RANK {
        state.begin_frame();
        assert_eq!(state.status(), None);
    }
    // The fourth sheds the probe, and the status says only that.
    state.begin_frame();
    let (subject, text) = state.status().unwrap();
    assert_eq!(subject, SUBJECT_LATE);
    assert_eq!(text, "SHED: PROBE");
    // The notice cleared: the probe comes back at the next frame, and the status goes with it.
    state.set_late(false);
    state.begin_frame();
    assert_eq!(state.status(), None);
    assert!(state.shedding());
}

// REQ: OA-REG-117
#[test]
fn a_piece_that_runs_runs_only_after_the_list_was_asked() {
    // Each non-safety piece that runs in the frame loop is called in exactly one place, and the
    // call sits under `admit` of its own entry: a piece added without one fails here.
    let surveillance = code_of(include_str!("surveillance.rs"));
    let runtime = code_of(include_str!("runtime.rs"));
    for (work, text, call) in [
        (FrameWork::RateStats, surveillance, ".note_pair("),
        (FrameWork::CaOnset, surveillance, "ledger.observe("),
        (FrameWork::AdsbCheck, runtime, "surveillance_adsb_check("),
        (FrameWork::ConflictProbe, runtime, "run_frame_cycle("),
    ] {
        let lines: Vec<&str> = text.lines().collect();
        let at: Vec<usize> = lines
            .iter()
            .enumerate()
            .filter(|(_, line)| line.contains(call) && !line.trim_start().starts_with("//"))
            .map(|(at, _)| at)
            .collect();
        assert_eq!(at.len(), 1, "{work:?}: {call} is called {} times", at.len());
        let ask = format!("FrameWork::{work:?}");
        let before = &lines[at[0].saturating_sub(14)..at[0]];
        assert!(
            before
                .iter()
                .any(|line| line.contains(&ask) && line.contains("admit")),
            "{work:?}: {call} is not under admit({ask})"
        );
    }
    // The quarantine description is begun in the runtime once; the view commands (safety, a
    // controller changes range and centre on battery) are begun in the two paths of a command.
    let asked = |work: FrameWork| {
        runtime
            .matches(&format!(
                "work_admit(runtime, crate::frame_work::FrameWork::{work:?})"
            ))
            .count()
    };
    assert_eq!(asked(FrameWork::QuarantineRecords), 1);
    assert_eq!(asked(FrameWork::LiveView), 2);
}

// REQ: OA-REG-117
#[test]
fn the_pieces_that_run_only_in_the_measuring_tools_are_marked_so_and_every_other_runs_in_the_frame()
{
    let offline: Vec<_> = ALL.iter().copied().filter(|w| !w.in_frame()).collect();
    assert_eq!(
        offline,
        [
            FrameWork::AreaProximity,
            FrameWork::InputLog,
            FrameWork::FrameArchive,
            FrameWork::TrackCounts,
            FrameWork::ScaleMeasure,
            FrameWork::IdentityMeasure,
        ]
    );
}

// REQ: OA-REG-131
#[test]
fn a_record_of_a_node_is_tag_58_with_no_body_and_a_tag_past_it_is_refused() {
    use crate::input_log::{decode_input, encode_input, LogInput};
    use crate::input_log_codec::CodecError;
    use crate::input_log_host::NODE_RECORD_KIND;
    use crate::interfacility::logged::NEIGHBOUR_RECORD_KIND;
    assert_eq!(NODE_RECORD_KIND, 58);
    assert_eq!(encode_input(&LogInput::Node).unwrap(), (58, vec![]));
    assert_eq!(decode_input(58, &[]).unwrap(), LogInput::Node);
    assert!(decode_input(58, &[0]).is_err());
    // Tag 57 is the record of the rules, 59 is of what the session itself does, the one after it says
    // that the log goes on in a new file, 61 is of the exchange with a neighbour, 62 of what the
    // altimeter folder gave, 63 of what the notice folder gave, 64 is of a switch-over order, 65 is
    // the flight restrictions', 66 of what the legacy file gave, and none past it is a record of this
    // log.
    let rules = LogInput::SessionRules { number: 1 };
    assert_eq!(decode_input(57, &[1, 0]).unwrap(), rules);
    assert_eq!(encode_input(&rules).unwrap(), (57, vec![1, 0]));
    assert_eq!(crate::input_log_set::KIND + 1, NEIGHBOUR_RECORD_KIND);
    let altimeter = crate::msaw_bridge::altimeter::RECORD_KIND;
    assert_eq!(NEIGHBOUR_RECORD_KIND + 1, altimeter);
    assert_eq!(altimeter + 1, crate::notam_sua::RECORD_KIND);
    let order = crate::sectors::SectorRequest::Cutover.log_kind();
    assert_eq!(crate::notam_sua::RECORD_KIND + 1, order);
    let legacy = crate::sectors::SectorRequest::LegacyRefused {
        why: crate::sectors::legacy::Why::CutShort,
        line: 0,
    };
    assert_eq!(order + 2, legacy.log_kind());
    for tag in legacy.log_kind() + 1..=u8::MAX {
        assert_eq!(
            decode_input(tag, &[]),
            Err(CodecError::UnknownTag("input", tag))
        );
    }
}

// REQ: OA-REG-131
#[test]
fn with_a_node_configured_the_node_rank_goes_first_and_the_pieces_ranks_are_one_later() {
    // Derivation: a session told of a node has five ranks, NODE first; a late frame sheds NODE
    // alone (no piece), the next sheds the statistics as well, and so on to five frames for all
    // of them. With no node the same frames shed the pieces from the first, as before, and no
    // text names NODE: the names, the ranks and the status of a session never told are those of
    // the tests above.
    let mut state = FrameWorkState::default();
    state.set_node(true);
    assert_eq!(state.ranks(), SHED_RANKS + 1);
    state.set_late(true);
    assert!(
        run_frame(&mut state).is_empty(),
        "the first late frame sheds the node only"
    );
    assert!(state.node_shed());
    assert_eq!(state.shed_names(), "NODE");
    assert_eq!(RANK_NAMES_WITH_NODE[1..], RANK_NAMES);
    for (frame, expected) in [(2, 1usize), (3, 2), (4, 3), (5, 4)] {
        let skipped = run_frame(&mut state);
        let mut ranks: Vec<u8> = skipped.iter().map(|w| w.rank().unwrap()).collect();
        ranks.sort_unstable();
        ranks.dedup();
        assert_eq!(ranks.len(), expected, "late frame {frame}");
    }
    assert_eq!(state.late_level(), 5);
    let mut plain = FrameWorkState::default();
    plain.set_late(true);
    assert_eq!(
        run_frame(&mut plain).len(),
        5,
        "no node: the first late frame sheds STATS"
    );
    assert!(!plain.node_shed());
    assert_eq!(plain.ranks(), SHED_RANKS);
}

// REQ: OA-REG-132
#[test]
fn the_node_rank_is_shed_on_battery_and_from_the_first_late_frame_and_not_with_no_node() {
    // Derivation: `node_shed` is what the shell asks to tell its node: true on battery and from
    // the first late frame with a node configured, false on mains with none shed, and false
    // always for a session with no node. It comes back with the first rank restored last.
    let mut state = FrameWorkState::default();
    state.set_power(BATTERY);
    assert!(!state.node_shed(), "no node configured");
    state.set_node(true);
    assert!(state.node_shed());
    state.set_power(MAINS);
    assert!(!state.node_shed());
    state.set_late(true);
    state.begin_frame();
    assert!(state.node_shed());
    state.set_late(false);
    state.begin_frame();
    assert!(
        !state.node_shed(),
        "the one rank shed is restored at the first frame after"
    );
}

// REQ: OA-REG-133
#[test]
fn the_status_on_battery_names_the_node_first_when_one_is_configured() {
    // Derivation: MSG-743 with the names `NODE STATS ADSB QUAR PROBE`; the under-a-minute and
    // runtime-unknown forms the same; the late status says the probe alone, as it does with no
    // node, and only from the frame that sheds the probe (the fifth with a node).
    let mut state = FrameWorkState::default();
    state.set_node(true);
    state.set_power(BATTERY);
    assert_eq!(
        state.status().unwrap().1,
        "ON BATTERY 90 MIN, SHED: NODE STATS ADSB QUAR PROBE"
    );
    state.set_power(Power {
        on_mains: false,
        runtime_left_s: 1,
    });
    assert_eq!(
        state.status().unwrap().1,
        "ON BATTERY, UNDER 1 MIN, SHED: NODE STATS ADSB QUAR PROBE"
    );
    state.set_power(Power {
        on_mains: false,
        runtime_left_s: 0,
    });
    assert_eq!(
        state.status().unwrap().1,
        "ON BATTERY, RUNTIME UNKNOWN, SHED: NODE STATS ADSB QUAR PROBE"
    );
    state.set_power(MAINS);
    state.set_late(true);
    for _ in 0..=LATE_VISIBLE_RANK {
        state.begin_frame();
        assert_eq!(state.status(), None);
    }
    state.begin_frame();
    assert_eq!(state.status().unwrap().1, "SHED: PROBE");
}
