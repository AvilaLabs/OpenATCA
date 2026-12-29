#![allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]

use super::*;
use std::io::Write as _;

/// What a look gave: the second and rows of a statement, or why one was refused and where.
fn said(found: Vec<SectorRequest>) -> Vec<Result<(i64, usize), (Why, u32)>> {
    let said = |request| match request {
        SectorRequest::Legacy(statement) => Ok((statement.second, statement.rows.len())),
        SectorRequest::LegacyRefused { why, line } => Err((why, line)),
        other => panic!("{other:?}"),
    };
    found.into_iter().map(said).collect()
}

const AT_NS: i64 = 2_000 * 1_000_000_000;

fn read(text: &str) -> Vec<Result<(i64, usize), (Why, u32)>> {
    let mut reader = Reader::new(PathBuf::new());
    let mut out = Vec::new();
    reader.take(text.as_bytes(), AT_NS / 1_000_000_000, &mut out);
    said(out)
}

const ROW: &str = "AAL1 0021 S1 - 35000\n";

// Derivation: one fault each. A statement short of its count, one a new first line cuts off, a
// row that does not parse, one with more rows than it says, one from ahead of the clock at
// 2000 s, and one no newer than the last: each is refused once, and the good one after it is
// taken. Taken without the count check the first would say legacy has one flight.
// REQ: OA-MIG-505
#[test]
fn a_statement_is_whole_or_it_is_not_used() {
    let good = |second| format!("LEGACY S1 {second} 1\n{ROW}END\n");
    let cases = [
        (format!("LEGACY S1 1000 2\n{ROW}END\n"), (Why::CutShort, 1)),
        (format!("LEGACY S1 1000 2\n{ROW}"), (Why::CutShort, 1)),
        (
            format!("LEGACY S1 1000 1\nAAL1 0021 S1\n{ROW}END\n"),
            (Why::BadRow, 2),
        ),
        (
            format!("LEGACY S1 1000 1\n{ROW}{ROW}END\n"),
            (Why::TooManyRows, 3),
        ),
        (format!("LEGACY S1 2001 0\nEND\n"), (Why::Ahead, 1)),
        (
            format!("LEGACY S1 1000 999\n{ROW}END\n"),
            (Why::TooManyRows, 1),
        ),
    ];
    for (bad, why) in cases {
        let found = read(&format!("{bad}{}", good(1_500)));
        assert_eq!(found, [Err(why), Ok((1_500, 1))], "{bad}");
    }
    let found = read(&format!("{}{}", good(1_500), good(1_500)));
    assert_eq!(found, [Ok((1_500, 1)), Err((Why::OutOfOrder, 4))]);
}

// Derivation: the file is read as it grows: half a statement, and half a line, give nothing;
// the rest gives the statement. A file cut down is said and read from its start.
// REQ: OA-MIG-505
#[test]
fn a_file_that_grows_is_read_as_it_grows() {
    let path = std::env::temp_dir().join(format!("oa-legacy-{}", std::process::id()));
    std::fs::write(&path, "LEGACY S1 1500 1\nAAL1 00").unwrap();
    let mut reader = Reader::new(path.clone());
    assert_eq!(said(reader.look(AT_NS)), []);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    file.write_all(b"21 S1 - -\nEND\n").unwrap();
    assert_eq!(said(reader.look(AT_NS)), [Ok((1_500, 1))]);
    assert_eq!(said(reader.look(AT_NS)), []);
    std::fs::write(&path, "LEGACY S1 1600 0\nEND\n").unwrap();
    let found = said(reader.look(AT_NS));
    assert_eq!(found, [Err((Why::Shortened, 4)), Ok((1_600, 0))]);
    std::fs::remove_file(&path).unwrap();
}
