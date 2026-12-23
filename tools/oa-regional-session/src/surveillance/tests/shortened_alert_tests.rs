//! What the block of an aircraft in an alert keeps where it has no room (OA-DSP-085): the order its rows
//! and tags are given up in, the mark that says more is not shown, and that the next pass has the
//! whole block back.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use oa_display::core::traffic::{
    altitude_doubt_tags_text, build_traffic_marked, is_tag_line, AlertState, BlockAlertMark,
    BlockMarks, Flash, TrafficGround, MORE_MARK, T_COAST, T_GROUND_UNKNOWN, T_IDENTITY_UNCONFIRMED,
    T_MOVE_UNCONFIRMED, T_UNCERTAIN,
};
use std::collections::BTreeSet;

/// Doubts of every sort: none, about the altitude, not about it, and both.
pub(super) const DOUBTS: [u16; 7] = [
    0,
    T_LOW_QUALITY,
    T_COAST | T_UNCERTAIN,
    T_MOVE_UNCONFIRMED | T_IDENTITY_UNCONFIRMED,
    T_COAST | T_MOVE_UNCONFIRMED | T_LOW_QUALITY,
    T_IDENTITY_UNCONFIRMED,
    T_GROUND_UNKNOWN,
];

/// The alert kinds by their tags, in the order of the row.
const KINDS: [&str; 5] = ["CA", "LA", "ALT", "RTE", "SUA"];
const DETAILS: [TrafficBlockDetail; 3] = [
    TrafficBlockDetail::Full,
    TrafficBlockDetail::AltitudeOnly,
    TrafficBlockDetail::SymbolOnly,
];

/// One unacknowledged alert of kind `kind` ([`KINDS`]) and none of another.
fn alert_of(address: u32, kind: usize) -> BlockAlertMark {
    let state = |at: usize| {
        if at == kind {
            AlertState::Unacknowledged
        } else {
            AlertState::None
        }
    };
    BlockAlertMark {
        address,
        conflict: state(0),
        terrain: state(1),
        altitude: state(2),
        route: state(3),
        sua: state(4),
        conflict_grade: 0,
    }
}

fn policy_of(address: u32, detail: TrafficBlockDetail) -> TrafficBlockPolicy {
    TrafficBlockPolicy {
        address,
        detail,
        flight_callsign: (detail == TrafficBlockDetail::Full).then_some(*b"UAL1\0\0\0\0"),
        ground: TrafficGround::NotReported,
        flight_plan_in_doubt: false,
        identity_claims: 0,
        assigned_ft: None,
        interim_ft: None,
        owner_unit: None,
    }
}

fn detail_at(index: usize) -> TrafficBlockDetail {
    DETAILS[index % 3]
}

/// The kind of alert of the aircraft at `index` of a scene; one in eleven has none.
fn kind_at(index: usize) -> Option<usize> {
    Some(index % 11 % 6).filter(|&kind| kind < KINDS.len())
}

/// Draws the targets of an index scene with their alerts, the tags blanked when `out`: the rows
/// recorded, and the targets with no block.
pub(super) fn draw_alerted_scene(
    list: &mut DisplayList,
    set: &TargetSet,
    out: bool,
) -> (oa_display::core::traffic::BlockSpans, Vec<u32>) {
    let addresses = targets_columns(set).addr.to_vec();
    let policy: Vec<_> = (0..)
        .zip(&addresses)
        .map(|(index, &address)| policy_of(address, detail_at(index)))
        .collect();
    let alerts: Vec<_> = (0..)
        .zip(&addresses)
        .filter_map(|(index, &address)| Some(alert_of(address, kind_at(index)?)))
        .collect();
    let mut spans = block_spans_new(addresses.len());
    build_traffic_marked(
        list,
        &block_projection(),
        &oa_geo::wgs84(),
        set,
        &NO_MARK,
        &mut spans,
        &BlockMarks {
            policy: Some(&policy),
            alerts: &alerts,
            flash: if out { Flash::Off } else { Flash::On },
            ..BlockMarks::default()
        },
    )
    .expect("traffic render");
    let blockless = (0..)
        .zip(addresses)
        .filter(|&(index, _)| oa_display::core::traffic::block_span(&spans, index).is_none())
        .map(|(_, address)| address)
        .collect();
    (spans, blockless)
}

/// The block of one aircraft, alone in its list, in an alert of `kind` when one is given.
fn one_block(
    detail: TrafficBlockDetail,
    flags: u16,
    kind: Option<usize>,
    flash: Flash,
) -> (DisplayList, BlockGroup) {
    claimed_block(detail, (flags, 0), kind, flash)
}

/// [`one_block`] with the claims of its policy besides its flags.
fn claimed_block(
    detail: TrafficBlockDetail,
    (flags, claims): (u16, u8),
    kind: Option<usize>,
    flash: Flash,
) -> (DisplayList, BlockGroup) {
    let mut target = block_target(flags);
    if detail == TrafficBlockDetail::SymbolOnly {
        target.alt_ft = NO_ALT;
    }
    let mut set = targets_new(1).unwrap();
    targets_push(&mut set, &target).unwrap();
    let mut list = list_new(traffic_caps(1, &NO_MARK).unwrap()).unwrap();
    let mut spans = block_spans_new(1);
    let alerts: Vec<_> = kind
        .into_iter()
        .map(|kind| alert_of(target.addr, kind))
        .collect();
    build_traffic_marked(
        &mut list,
        &block_projection(),
        &oa_geo::wgs84(),
        &set,
        &NO_MARK,
        &mut spans,
        &BlockMarks {
            policy: Some(&[TrafficBlockPolicy {
                identity_claims: claims,
                ..policy_of(target.addr, detail)
            }]),
            alerts: &alerts,
            flash,
            ..BlockMarks::default()
        },
    )
    .unwrap();
    let columns = targets_columns(&set);
    let groups = collect_block_groups(&list, &block_projection(), &columns, &[], &spans).unwrap();
    (list, groups[0])
}

/// The rows of a block that are drawn, from the top.
fn drawn_rows<'a>(list: &'a DisplayList, group: &BlockGroup) -> Vec<&'a str> {
    (group.start as usize..group.end as usize)
        .map(|row| text_at(list, row))
        .filter(|text| !text.is_empty())
        .collect()
}

/// Every form of the block as it is drawn. Each has the box the placer was told, which has the mark in
/// it, and its rows one pitch apart from the top.
fn forms_drawn(list: &DisplayList, group: &BlockGroup) -> Vec<Vec<String>> {
    let mut drawn = Vec::new();
    for form in reduced_forms(list, group).unwrap() {
        if form.rows == 0 {
            continue;
        }
        let mut list = list.clone();
        let reduced = reduced_to(&list, group, form).unwrap();
        apply_reduced(&mut list, group, reduced).unwrap();
        let shown: Vec<usize> = (group.start as usize..group.end as usize)
            .filter(|&row| !text_at(&list, row).is_empty())
            .collect();
        let boxes: Vec<_> = shown
            .iter()
            .map(|&row| text_row_bounds(&list, row).unwrap())
            .collect();
        let hull = TextBounds {
            x0: boxes.iter().map(|b| b.x0).min().unwrap(),
            y0: boxes.iter().map(|b| b.y0).min().unwrap(),
            x1: boxes.iter().map(|b| b.x1).max().unwrap(),
            y1: boxes.iter().map(|b| b.y1).max().unwrap(),
        };
        assert_eq!(hull, reduced.bounds, "{form:?}");
        for pair in shown.windows(2) {
            assert_eq!(
                list.texts.y[pair[1]] - list.texts.y[pair[0]],
                14 * 16,
                "{form:?}"
            );
        }
        drawn.push(
            drawn_rows(&list, group)
                .into_iter()
                .map(str::to_owned)
                .collect(),
        );
    }
    drawn
}

// The order in which a block with an alert gives up what it shows: line 3 and the Mode A line, the doubt
// tags that are not about the altitude, the callsign, and last the altitude with its doubts for the
// callsign again. A block without a callsign is not shortened. The last row of each form ends in the mark,
// in both halves of the flash and for every kind of alert. With no alert the block has the one form it had,
// with no mark.
// Mutation killed: a step left out or in another place, a block without a callsign shortened, the altitude
// kept without its doubt, the first step without the mark, the mark left out of the box.
// REQ: OA-DSP-085, OA-DSP-101
#[test]
fn a_block_with_an_alert_is_shortened_in_order_and_says_so() {
    use TrafficBlockDetail::{AltitudeOnly, Full, SymbolOnly};
    let both = T_UNCERTAIN | T_LOW_QUALITY;
    // `#` stands for the alert tags, blank or not.
    let cases: [(TrafficBlockDetail, u16, &[&[&str]]); 11] = [
        (
            Full,
            both,
            &[
                &["#", "UAL1", "270", "UNC LQ\u{bb}"],
                &["#", "UAL1", "270", "LQ\u{bb}"],
                &["#", "270", "LQ\u{bb}"],
                &["#", "UAL1\u{bb}"],
            ],
        ),
        (
            Full,
            T_LOW_QUALITY,
            &[
                &["#", "UAL1", "270", "LQ\u{bb}"],
                &["#", "270", "LQ\u{bb}"],
                &["#", "UAL1\u{bb}"],
            ],
        ),
        (
            Full,
            T_UNCERTAIN,
            &[
                &["#", "UAL1", "270", "UNC\u{bb}"],
                &["#", "UAL1", "270\u{bb}"],
                &["#", "270\u{bb}"],
                &["#", "UAL1\u{bb}"],
            ],
        ),
        (
            Full,
            0,
            &[
                &["#", "UAL1", "270\u{bb}"],
                &["#", "270\u{bb}"],
                &["#", "UAL1\u{bb}"],
            ],
        ),
        (AltitudeOnly, both, &[]),
        (AltitudeOnly, T_LOW_QUALITY, &[]),
        (AltitudeOnly, T_UNCERTAIN, &[]),
        (AltitudeOnly, 0, &[]),
        (SymbolOnly, both, &[]),
        (SymbolOnly, T_UNCERTAIN, &[]),
        (SymbolOnly, 0, &[]),
    ];
    for (detail, flags, forms) in cases {
        for (kind, name) in KINDS.iter().enumerate() {
            for flash in [Flash::On, Flash::Off] {
                let tag = if flash == Flash::On {
                    (*name).to_owned()
                } else {
                    " ".repeat(name.len())
                };
                let want: Vec<Vec<String>> = forms
                    .iter()
                    .map(|rows| rows.iter().map(|row| row.replace('#', &tag)).collect())
                    .collect();
                let (list, group) = one_block(detail, flags, Some(kind), flash);
                assert_eq!(
                    forms_drawn(&list, &group),
                    want,
                    "{detail:?} {flags:#x} {name} {flash:?}"
                );
            }
        }
    }
    let (list, group) = one_block(Full, both, None, Flash::On);
    assert_eq!(forms_drawn(&list, &group), [["UAL1", "270", "UNC LQ"]]);
    let (list, group) = one_block(AltitudeOnly, both, None, Flash::On);
    assert!(forms_drawn(&list, &group).is_empty());
}

// A radar that contradicts the aircraft's reports doubts the altitude they carry: `RADAR?` and `POS?` stay
// beside it when the other tags go, and the callsign is given up before they are.
// Mutation killed: either tag left out of the ones kept, or a claim that is not about the altitude kept.
// REQ: OA-DSP-085
#[test]
fn a_radar_that_contradicts_the_reports_stays_beside_the_altitude() {
    use oa_display::core::traffic::{CLAIM_CALLSIGN, MARK_POSITION_DOUBT, T_RADAR_DISAGREES};
    let claims = CLAIM_CALLSIGN | MARK_POSITION_DOUBT;
    for (flags, whole, kept) in [
        (T_UNCERTAIN, "UNC CS2? POS?", "POS?"),
        (
            T_UNCERTAIN | T_RADAR_DISAGREES,
            "UNC RADAR? CS2? POS?",
            "RADAR? POS?",
        ),
    ] {
        let (list, group) = claimed_block(
            TrafficBlockDetail::Full,
            (flags, claims),
            Some(0),
            Flash::On,
        );
        let (whole, kept) = (format!("{whole}{MORE_MARK}"), format!("{kept}{MORE_MARK}"));
        let want: [&[&str]; 4] = [
            &["CA", "UAL1", "270", &whole],
            &["CA", "UAL1", "270", &kept],
            &["CA", "270", &kept],
            &["CA", "UAL1\u{bb}"],
        ];
        assert_eq!(forms_drawn(&list, &group), want);
    }
}

// A full block whose altitude is not known never gives up its callsign for the altitude row.
// REQ: OA-DSP-085
#[test]
fn a_callsign_is_not_given_up_for_an_altitude_that_is_not_known() {
    let mut target = block_target(T_LOW_QUALITY);
    target.alt_ft = NO_ALT;
    let (list, set, spans) = marked_target_scene(
        &target,
        Some(AlertState::Unacknowledged),
        BlockMarks::default(),
    );
    let columns = targets_columns(&set);
    let groups = collect_block_groups(&list, &block_projection(), &columns, &[], &spans).unwrap();
    let forms = forms_drawn(&list, &groups[0]);
    assert_eq!(forms.len(), 2, "{forms:?}");
    assert!(
        forms.iter().all(|rows| rows[1].starts_with("UAL1")),
        "{forms:?}"
    );
}

// Each kind of alert alone, at each level of detail and in both halves of the flash: with every place in
// reach taken the block goes whole to a place out of reach; in a hole the size of one of its forms, in a
// scope otherwise covered, it takes that form, though a smaller one fits too; with no hole, none.
// Mutation killed: a kind of alert left out of the ones a block is placed for, a form not tried or tried
// out of turn.
// REQ: OA-DSP-085, OA-DSP-101
#[test]
fn a_block_is_placed_whole_beyond_reach_or_shortened_for_each_kind_of_alert_alone() {
    let projection = block_projection();
    for detail in DETAILS {
        for (kind, name) in KINDS.iter().enumerate() {
            for flash in [Flash::On, Flash::Off] {
                let case = format!("{detail:?} {name} {flash:?}");
                let flags = T_UNCERTAIN | T_LOW_QUALITY;
                let (list, group) = one_block(detail, flags, Some(kind), flash);
                let symbols = [group.center];
                let choose = |placed: &[TextBounds], priority: &[TextBounds]| {
                    let obstacles = BlockPlacementObstacles { placed, priority };
                    choose_renderable_block(&group, &list, &projection, obstacles, &symbols, &[])
                        .unwrap()
                };
                let whole = group.original;
                let (w, h) = (whole.x1 - whole.x0, whole.y1 - whole.y0);
                let BlockChoice::Whole(far) =
                    choose(&every_place_in_reach(group.center, w, h), &[])
                else {
                    unreachable!("{case}: not placed out of reach")
                };
                assert_eq!(far, place_candidate(group.center, w, h, 25), "{case}");
                for form in reduced_forms(&list, &group).unwrap() {
                    if form.rows == 0 {
                        continue;
                    }
                    let size = reduced_to(&list, &group, form).unwrap().bounds;
                    let clear = BlockPlacementObstacles {
                        placed: &[],
                        priority: &[],
                    };
                    let (w, h) = (size.x1 - size.x0, size.y1 - size.y0);
                    let hole =
                        choose_block_bounds(group.center, w, h, clear, &symbols, &[], &projection);
                    let bands = [
                        rect(0, 0, 800, hole.y0),
                        rect(0, hole.y1, 800, 600),
                        rect(0, hole.y0, hole.x0, hole.y1),
                        rect(hole.x1, hole.y0, 800, hole.y1),
                    ];
                    let BlockChoice::Shortened(reduced) = choose(&[], &bands) else {
                        unreachable!("{case}: {form:?} is not placed in its hole")
                    };
                    assert_eq!((reduced.form, reduced.bounds), (form, hole), "{case}");
                }
                let covered = choose(&[], &[rect(0, 0, 800, 600)]);
                assert!(matches!(covered, BlockChoice::NotPlaced), "{case}");
            }
        }
    }
}

/// One pass over the scene's blocks.
fn pass_over(
    scene: &mut IndexScene,
    obstacle_start: Option<usize>,
    groups: &mut Vec<BlockGroup>,
    grid: &mut BlockGrid,
) -> BlockCounts {
    let mut counts = BlockCounts::default();
    declutter_blocks(
        &mut scene.list,
        &BlockPass {
            projection: &block_projection(),
            targets: &targets_columns(&scene.set),
            symbol_only: &scene.blockless,
            spans: scene.spans.as_ref().expect("recorded rows"),
            obstacle_start,
            obstacle_rects: 0..0,
            keep_out: (0, 0),
        },
        groups,
        &mut counts,
        grid,
    )
    .expect("declutter pass");
    counts
}

// In crowded scenes, over the three passes of a frame: a block that is drawn whole has no mark, one
// that is shortened for an alert has it once, at the end of its last row, and no other block has it. An
// altitude is drawn with every doubt about it. A block with none of its rows leaves its symbol ringed
// when it held a doubt or an alert. After each pass every row can be put back on the text the build gave
// it, one pitch below the row above, whatever form the pass drew, and every form is drawn somewhere.
// Mutation killed: a row left closed up or on the part of its tags for the next pass, the mark left on a
// block with no alert, a doubted altitude without its doubt, a hidden alerting block with no ring.
// REQ: OA-DSP-085, OA-REG-019
#[test]
fn shortened_blocks_say_so_and_are_whole_again_for_the_next_pass() {
    let shapes = [
        (60, (380, 300, 430, 330), 20, 4),
        (140, (100, 150, 700, 580), 120, 10),
        (300, (4, 108, 796, 596), 40, 30),
        (90, (4, 560, 796, 596), 30, 6),
    ];
    let mut seen = BTreeSet::new();
    for seed in 1..=4u64 {
        for shape in shapes {
            let mut scene = index_scene_with(seed, shape, true);
            let built = scene.list.clone();
            let mut grid = BlockGrid::new(shape.0, 800, 600, BLOCK_GRID_TEXT_ENTRIES).unwrap();
            let mut groups = Vec::new();
            for obstacle_start in [None, Some(scene.warning_start), Some(scene.warning_start)] {
                let counts = pass_over(&mut scene, obstacle_start, &mut groups, &mut grid);
                for group in &groups {
                    let index = (group.address - 0x100) as usize;
                    check_drawn(&scene, &built, (group, index), &counts, &mut seen);
                }
                let (mut list, mut again) = (scene.list.clone(), Vec::new());
                refresh_block_groups(&mut list, &groups, &mut again).expect("whole rows");
                for group in &groups {
                    let rows = group.start as usize..group.end as usize;
                    assert_eq!(
                        list.texts.start[rows.clone()],
                        built.texts.start[rows.clone()]
                    );
                    assert_eq!(list.texts.len[rows.clone()], built.texts.len[rows]);
                }
            }
        }
    }
    let every: BTreeSet<_> = [
        ("Full", 0b1111, false),
        ("Full", 0b1111, true),
        ("Full", 0b0111, false),
        ("Full", 0b1101, true),
        ("Full", 0b0101, false),
        ("Full", 0b0011, false),
    ]
    .into_iter()
    .map(|(detail, rows, part)| (detail.to_owned(), rows, part))
    .collect();
    let missing: Vec<_> = every.difference(&seen).collect();
    assert!(missing.is_empty(), "never drawn: {missing:?} of {seen:?}");
    assert!(seen.iter().all(|form| form.0 == "Full"), "{seen:?}");
}

/// Checks one block as a pass left it, and adds the form it was shortened to for its alert, if it was:
/// its detail, the rows kept, and whether its tag row was drawn in part.
fn check_drawn(
    scene: &IndexScene,
    built: &DisplayList,
    (group, index): (&BlockGroup, usize),
    counts: &BlockCounts,
    seen: &mut BTreeSet<(String, u32, bool)>,
) {
    let rows = group.start as usize..group.end as usize;
    let shown: Vec<&str> = rows.clone().map(|row| text_at(&scene.list, row)).collect();
    let whole: Vec<&str> = rows.map(|row| text_at(built, row)).collect();
    let marks = shown.iter().map(|row| row.matches(MORE_MARK).count());
    let marks: usize = marks.sum();
    let detail = detail_at(index);
    let flags = DOUBTS[index % 7];
    let alerting = kind_at(index).is_some();
    let case = format!("{detail:?} {flags:#x} {shown:?} of {whole:?}");
    if shown.iter().all(|row| row.is_empty()) {
        let ringed = counts.unplaced_marks.contains(&group.center);
        let doubted = whole.iter().any(|row| is_tag_line(row));
        assert!(ringed || !(alerting || doubted), "{case}: no ring");
        return;
    }
    if shown == whole || !alerting {
        assert_eq!(marks, 0, "{case}");
        return;
    }
    let last = shown.iter().rposition(|row| !row.is_empty()).unwrap();
    assert!(marks == 1 && shown[last].ends_with(MORE_MARK), "{case}");
    let mut doubts = oa_display::core::text::text_new();
    altitude_doubt_tags_text(&mut doubts, flags, 0, 0);
    let doubts = oa_display::core::text::text_str(&doubts);
    let altitude = shown.iter().any(|row| row.starts_with("270"));
    for doubt in doubts.split_ascii_whitespace() {
        let words = shown[last].trim_end_matches(MORE_MARK).split(' ');
        assert!(
            !altitude || words.clone().any(|word| word == doubt),
            "{case}"
        );
    }
    let kept = (0..).zip(&shown).filter(|(_, row)| !row.is_empty());
    let kept = kept.fold(0u32, |kept, (at, _)| kept | 1 << at);
    let part = shown[last].trim_end_matches(MORE_MARK) != whole[last];
    seen.insert((format!("{detail:?}"), kept, part));
}
