//! The wake table: every cell against a separately written list of the printed table (JO 7110.65BB
//! CHG 2, TBL 5-5-2), the types the Order names, and the unknown cases.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_terminal_aids::wake::*;

/// The printed table, one entry per filled cell: (leader, follower, miles). Every other cell is blank.
const PRINTED: [(char, char, f64); 31] = [
    ('A', 'B', 5.0),
    ('A', 'C', 6.0),
    ('A', 'D', 6.0),
    ('A', 'E', 7.0),
    ('A', 'F', 7.0),
    ('A', 'G', 7.0),
    ('A', 'H', 8.0),
    ('A', 'I', 8.0),
    ('B', 'B', 3.0),
    ('B', 'C', 4.0),
    ('B', 'D', 4.0),
    ('B', 'E', 5.0),
    ('B', 'F', 5.0),
    ('B', 'G', 5.0),
    ('B', 'H', 5.0),
    ('B', 'I', 6.0),
    ('C', 'E', 3.5),
    ('C', 'F', 3.5),
    ('C', 'G', 3.5),
    ('C', 'H', 5.0),
    ('C', 'I', 6.0),
    ('D', 'B', 3.0),
    ('D', 'C', 4.0),
    ('D', 'D', 4.0),
    ('D', 'E', 5.0),
    ('D', 'F', 5.0),
    ('D', 'G', 5.0),
    ('D', 'H', 6.0),
    ('D', 'I', 6.0),
    ('E', 'I', 4.0),
    ('F', 'I', 4.0),
];

fn cat(c: char) -> Category {
    CATEGORIES[(c as u8 - b'A') as usize]
}

// REQ: OA-DSP-147
#[test]
fn every_cell_of_the_table_is_the_printed_one_and_a_blank_is_no_minimum() {
    for l in 'A'..='I' {
        for f in 'A'..='I' {
            let printed = PRINTED.iter().find(|&&(a, b, _)| a == l && b == f);
            let got = minimum_tenths_nm(cat(l), cat(f));
            match printed {
                Some(&(_, _, nm)) => {
                    assert_eq!(got.map(f64::from), Some(nm * 10.0), "{l} behind {f}");
                }
                None => assert_eq!(got, None, "{l} then {f} is blank"),
            }
        }
    }
    assert_eq!(MINIMA_TENTHS_NM.len(), 9);
    // Rows G, H and I are blank in full, and column A is blank in full.
    for l in ['G', 'H', 'I'] {
        assert!(MINIMA_TENTHS_NM[cat(l).index()].iter().all(|&t| t == 0));
    }
    assert!(MINIMA_TENTHS_NM.iter().all(|row| row[0] == 0));
}

// REQ: OA-DSP-147
#[test]
fn categories_have_their_places_and_letters() {
    for (i, c) in CATEGORIES.iter().enumerate() {
        assert_eq!(c.index(), i);
        assert_eq!(c.letter(), b'A' + i as u8);
    }
}

/// Designators read from the printed pages of JO 7360.1K Appendix A (CWT column), page images
/// A-2 (PDF page 11) and A-15 (PDF page 24), one or more of every category.
const PRINTED_TYPES: [(&[u8; 4], Category); 16] = [
    (b"A225", Category::A),
    (b"A388", Category::A),
    (b"A332", Category::B),
    (b"B744", Category::B),
    (b"B77W", Category::B),
    (b"A306", Category::C),
    (b"B764", Category::C),
    (b"B741", Category::D),
    (b"B778", Category::D),
    (b"B752", Category::E),
    (b"B753", Category::E),
    (b"B738", Category::F),
    (b"A320", Category::F),
    (b"A3\0\0", Category::G),
    (b"A20\0", Category::H),
    (b"A19\0", Category::I),
];

// REQ: OA-DSP-147
#[test]
fn the_types_read_from_the_order_match_the_printed_pages() {
    for (d, c) in PRINTED_TYPES {
        assert_eq!(category_of(d), Ok(c), "{d:?}");
    }
    // Every category has at least one type in the table.
    for c in CATEGORIES {
        assert!(
            oa_terminal_aids::wake_types::ASSIGNED
                .iter()
                .any(|&(_, k)| k == c),
            "{c:?}"
        );
    }
}

// REQ: OA-DSP-147
#[test]
fn the_generated_list_is_sorted_without_repeats_and_names_its_edition() {
    use oa_terminal_aids::wake_types::*;
    assert!(ASSIGNED.windows(2).all(|w| w[0].0 < w[1].0));
    assert_eq!(ASSIGNED.len(), 2645);
    let count = |k: Category| ASSIGNED.iter().filter(|&&(_, c)| c == k).count();
    let counts: Vec<usize> = CATEGORIES.iter().map(|&k| count(k)).collect();
    assert_eq!(counts, [2, 16, 12, 41, 2, 143, 97, 185, 2147]);
    assert_eq!(EDITION, "FAA Order JO 7360.1K, 06/12/2025");
    assert_eq!(SOURCE_SHA256.len(), 64);
}

// REQ: OA-DSP-147
#[test]
fn a_type_not_assigned_a_category_is_not_in_the_table_and_none_is_no_type() {
    // Listed in the order without a CWT (AG1, a gyroplane), absent from it, and not a designator.
    for t in [*b"AG1\0", *b"ZZZZ", *b"A38\0", *b"B73\0", *b"H1\0\0"] {
        assert_eq!(category_of(&t), Err(TypeUnknown::NotInTable), "{t:?}");
    }
    assert_eq!(category_of(&[0; 4]), Err(TypeUnknown::NoType));
}

// REQ: OA-DSP-147
#[test]
fn a_pair_is_a_minimum_in_metres_no_minimum_or_unknown() {
    // Super leader, B757 follower: 7 NM.
    assert_eq!(pair_wake(b"A388", b"B752"), PairWake::Minimum(7.0 * 1852.0));
    assert_eq!(pair_wake(b"A388", b"B753"), PairWake::Minimum(7.0 * 1852.0));
    // B757 behind B757, and a super behind a B757, have blank cells.
    assert_eq!(pair_wake(b"B752", b"B753"), PairWake::NoMinimum);
    assert_eq!(pair_wake(b"B752", b"A388"), PairWake::NoMinimum);
    assert_eq!(pair_wake(b"A388", b"A388"), PairWake::NoMinimum);
    // A type with no category on either side is unknown, never no minimum.
    let none = [0; 4];
    assert_eq!(
        pair_wake(&none, b"A388"),
        PairWake::Unknown(TypeUnknown::NoType)
    );
    assert_eq!(
        pair_wake(b"A388", &none),
        PairWake::Unknown(TypeUnknown::NoType)
    );
    assert_eq!(
        pair_wake(b"ZZZZ", b"A388"),
        PairWake::Unknown(TypeUnknown::NotInTable)
    );
    assert_eq!(
        pair_wake(b"A388", b"ZZZZ"),
        PairWake::Unknown(TypeUnknown::NotInTable)
    );
    // A B737 (F) behind a B744 (B): the F row is blank, so no minimum; a B744 (B) leader
    // behind which a B738 (F) follows needs 5 NM, and a C172 (I) behind a B744 needs 6 NM.
    assert_eq!(pair_wake(b"B738", b"B744"), PairWake::NoMinimum);
    assert_eq!(pair_wake(b"B744", b"B738"), PairWake::Minimum(5.0 * 1852.0));
    assert_eq!(pair_wake(b"B744", b"C172"), PairWake::Minimum(6.0 * 1852.0));
    assert_eq!(pair_wake(b"A388", b"C172"), PairWake::Minimum(8.0 * 1852.0));
    // No type outranks a type not in the table, whichever side holds it.
    assert_eq!(
        pair_wake(b"ZZZZ", &none),
        PairWake::Unknown(TypeUnknown::NoType)
    );
    assert_eq!(
        pair_wake(&none, b"ZZZZ"),
        PairWake::Unknown(TypeUnknown::NoType)
    );
}

// REQ: OA-DSP-147
#[test]
fn the_half_mile_cells_are_exact_in_metres() {
    let c = cat('C');
    let e = cat('E');
    assert_eq!(minimum_tenths_nm(c, e), Some(35));
    let metres = f64::from(35u8) / 10.0 * METRES_PER_NM;
    assert_eq!(metres, 6482.0);
}

// REQ: OA-DSP-147
#[test]
fn the_table_text_names_the_edition_and_every_cell_and_fits_its_bound() {
    let mut buf = [0u8; TABLE_TEXT_MAX];
    let n = table_text(&mut buf).unwrap();
    assert_eq!(n, TABLE_TEXT_MAX);
    let text = std::str::from_utf8(&buf[..n]).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 1 + 9);
    assert_eq!(lines[0], oa_terminal_aids::wake_types::SOURCE_SHA256);
    assert_eq!(lines[1], "000 050 060 060 070 070 070 080 080 ");
    assert_eq!(lines[3], "000 000 000 000 035 035 035 050 060 ");
    let mut short = [0u8; TABLE_TEXT_MAX - 1];
    assert_eq!(table_text(&mut short), None);
}
