//! The wake turbulence table for aircraft on approach: an aircraft type designator to its
//! category, and a pair of categories to the separation required in trail. Core (pure).
//!
//! Source: FAA Order JO 7110.65BB with Changes 1 to 3 (CHG 2 dated 22 January 2026), paragraph
//! 5-5-4 subparagraph h (the minima of TBL 5-5-2, Wake Turbulence Separation for On Approach, for an
//! aircraft on approach behind another to the same runway) and the Pilot/Controller Glossary
//! entry AIRCRAFT WAKE CATEGORIES (Categories A to I). The figures of [`MINIMA_TENTHS_NM`] are
//! those of the printed table, read from the page; a blank cell of the table is `0` here, which
//! means the table gives no wake minimum for the pair (the ordinary radar minimum still applies and
//! is not this crate's to give).
//!
//! The category of each aircraft type designator is that of the CWT column of FAA Order JO 7360.1K,
//! Aircraft Type Designators (12 June 2025), Appendix A, read by `tools/gen_wake_types.py` into
//! [`crate::wake_types`]. The CWT categories are the A to I of TBL 5-5-2: JO 7360.1K paragraph 2-11
//! defers their definition to JO 7110.126, Consolidated Wake Turbulence, whose contents JO 7110.65BB
//! incorporated for terminal facilities (its change summary) with the same nine categories A to I,
//! and the two orders agree on every type the 7110.65 Pilot/Controller Glossary names: A388 is
//! Category A, all B757 (B752, B753) are Category E, and a B737 is a Category F aircraft. A type
//! the order assigns no CWT, or does not list, is "not in the table"; it is never given a category
//! by a guess, and never treated as small (UK-010).

/// The categories of the table, rows and columns A to I.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Category {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
}

/// Every category, in the order of the table's rows and columns.
pub const CATEGORIES: [Category; 9] = [
    Category::A,
    Category::B,
    Category::C,
    Category::D,
    Category::E,
    Category::F,
    Category::G,
    Category::H,
    Category::I,
];

impl Category {
    /// The place of the category in the table, 0 for A to 8 for I.
    pub const fn index(self) -> usize {
        match self {
            Category::A => 0,
            Category::B => 1,
            Category::C => 2,
            Category::D => 3,
            Category::E => 4,
            Category::F => 5,
            Category::G => 6,
            Category::H => 7,
            Category::I => 8,
        }
    }

    /// The letter of the category.
    pub const fn letter(self) -> u8 {
        b'A' + self.index() as u8
    }
}

/// The separation required in trail on approach, in tenths of a nautical mile, `[leader][follower]`
/// by [`Category::index`]; `0` is a blank cell (no wake minimum). TBL 5-5-2 of JO 7110.65BB CHG 2.
pub const MINIMA_TENTHS_NM: [[u8; 9]; 9] = [
    // Follower:  A   B   C   D   E   F   G   H   I
    /* A */
    [0, 50, 60, 60, 70, 70, 70, 80, 80],
    /* B */ [0, 30, 40, 40, 50, 50, 50, 50, 60],
    /* C */ [0, 0, 0, 0, 35, 35, 35, 50, 60],
    /* D */ [0, 30, 40, 40, 50, 50, 50, 60, 60],
    /* E */ [0, 0, 0, 0, 0, 0, 0, 0, 40],
    /* F */ [0, 0, 0, 0, 0, 0, 0, 0, 40],
    /* G */ [0; 9],
    /* H */ [0; 9],
    /* I */ [0; 9],
];

/// Metres in a nautical mile (exact, by definition).
pub const METRES_PER_NM: f64 = 1852.0;

/// Why an aircraft has no category.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeUnknown {
    /// The flight record holds no type.
    NoType,
    /// A type is held, and the table gives it no category.
    NotInTable,
}

/// Every [`TypeUnknown`], in the order of its counts.
pub const TYPE_UNKNOWNS: [TypeUnknown; 2] = [TypeUnknown::NoType, TypeUnknown::NotInTable];

/// The category of an aircraft type designator, or why it has none. A designator of all zero
/// bytes is no type; any other that the order does not assign a category is not in the table.
pub fn category_of(designator: &[u8; 4]) -> Result<Category, TypeUnknown> {
    if *designator == [0; 4] {
        return Err(TypeUnknown::NoType);
    }
    crate::wake_types::ASSIGNED
        .binary_search_by(|(d, _)| d.cmp(designator))
        .ok()
        .and_then(|i| crate::wake_types::ASSIGNED.get(i))
        .map(|&(_, c)| c)
        .ok_or(TypeUnknown::NotInTable)
}

/// The wake minimum behind a leader of one category for a follower of another, in tenths of a
/// nautical mile; `None` when the table has a blank cell.
pub fn minimum_tenths_nm(leader: Category, follower: Category) -> Option<u8> {
    MINIMA_TENTHS_NM
        .get(leader.index())
        .and_then(|row| row.get(follower.index()))
        .copied()
        .filter(|&t| t != 0)
}

/// What the table says of one leader and follower.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PairWake {
    /// The wake minimum, metres.
    Minimum(f64),
    /// Both categories are known and the table gives no wake minimum for the pair.
    NoMinimum,
    /// One of the two has no category. Never read as a small aircraft or as no minimum.
    Unknown(TypeUnknown),
}

/// The table's answer for a leader's and a follower's type designators. When both are unknown the
/// reason is the leader's, and no type is named before a type that is not in the table.
pub fn pair_wake(leader: &[u8; 4], follower: &[u8; 4]) -> PairWake {
    match (category_of(leader), category_of(follower)) {
        (Ok(l), Ok(f)) => match minimum_tenths_nm(l, f) {
            Some(t) => PairWake::Minimum(f64::from(t) / 10.0 * METRES_PER_NM),
            None => PairWake::NoMinimum,
        },
        (Err(TypeUnknown::NoType), _) | (_, Err(TypeUnknown::NoType)) => {
            PairWake::Unknown(TypeUnknown::NoType)
        }
        _ => PairWake::Unknown(TypeUnknown::NotInTable),
    }
}

/// The decimal digit for the low figure of `v`.
fn digit(v: u8) -> u8 {
    b'0' + v % 10
}

/// The table as text, for the digest a log records so that a replay under another table is refused:
/// the SHA-256 of the order the types are read from, then one line of the minima for each leader.
/// A change to any figure or to the edition changes it.
pub fn table_text(out: &mut [u8]) -> Option<usize> {
    let mut n = 0usize;
    let mut put = |b: u8| -> Option<()> {
        *out.get_mut(n)? = b;
        n += 1;
        Some(())
    };
    for &b in crate::wake_types::SOURCE_SHA256.as_bytes() {
        put(b)?;
    }
    put(b'\n')?;
    for row in &MINIMA_TENTHS_NM {
        for &t in row {
            for &b in &[digit(t / 100), digit(t / 10), digit(t), b' '] {
                put(b)?;
            }
        }
        put(b'\n')?;
    }
    Some(n)
}

/// The most bytes [`table_text`] writes: the 64-character digest and its line, and nine rows.
pub const TABLE_TEXT_MAX: usize = 65 + 9 * (9 * 4 + 1);
