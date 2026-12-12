//! Several consecutive days as one session (row w2-66). The clips of the days are read as one
//! stream, so the run has one runtime, one clock, one input log and one audit chain from the first
//! day to the last. A clip is a cut of one window of time, which its `.source` file states;
//! the days given must follow one another with no gap and no overlap, or the run is refused,
//! naming the two clips, before anything is read.

use std::path::{Path, PathBuf};

const FROM_KEY: &str = "window_from_unix_ns:";
const TO_KEY: &str = "window_to_unix_ns:";

/// The half-open window of time a clip was cut from, Unix nanoseconds, from the text of its
/// `.source` file.
pub fn parse_window(text: &str) -> Result<(i64, i64), String> {
    let find = |key: &str| -> Result<i64, String> {
        let value = text
            .lines()
            .find_map(|line| line.strip_prefix(key))
            .ok_or_else(|| format!("no {key} line"))?;
        value
            .trim()
            .parse()
            .map_err(|_| format!("{key} is not a whole number"))
    };
    let (from, to) = (find(FROM_KEY)?, find(TO_KEY)?);
    if from >= to {
        return Err(format!("the window is empty ({from} to {to})"));
    }
    Ok((from, to))
}

/// The `.source` file beside a clip.
fn source_path(clip: &Path) -> PathBuf {
    let mut name = clip.as_os_str().to_os_string();
    name.push(".source");
    PathBuf::from(name)
}

fn clip_name(clip: &Path) -> String {
    clip.file_name().map_or_else(
        || clip.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Refuses windows that do not follow one another: each starts where the one before it ends.
/// `windows` are the clip names and their windows, in the order they are to be read.
pub fn check_windows(windows: &[(String, i64, i64)]) -> Result<(), String> {
    for pair in windows.windows(2) {
        let (Some((before, _, end)), Some((after, start, _))) = (pair.first(), pair.get(1)) else {
            continue;
        };
        if start > end {
            return Err(format!(
                "{before} and {after} are not consecutive: a gap of {} s between the cuts",
                (start - end) / 1_000_000_000
            ));
        }
        if start < end {
            return Err(format!(
                "{before} and {after} are not consecutive: they overlap by {} s",
                (end - start) / 1_000_000_000
            ));
        }
    }
    Ok(())
}

/// Refuses clips whose days are not consecutive, by name, reading each clip's `.source` file. One
/// clip is always accepted: it needs no `.source` file.
pub fn check_consecutive(clips: &[PathBuf]) -> Result<(), String> {
    if clips.len() < 2 {
        return Ok(());
    }
    let mut windows = Vec::new();
    for clip in clips {
        let name = clip_name(clip);
        let path = source_path(clip);
        // The note is read through the guard like the clip, so a sealed clip is refused before it.
        let text = oa_sealed::read_to_string(&path).map_err(|error| {
            format!(
                "{name}: its source file {} is not read: {error}",
                path.display()
            )
        })?;
        let (from, to) = parse_window(&text).map_err(|error| format!("{name}: {error}"))?;
        windows.push((name, from, to));
    }
    check_windows(&windows)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const DAY: i64 = 86_400_000_000_000;
    const DAY_8: i64 = 1_796_688_000_000_000_000;

    fn named(name: &str, from: i64, to: i64) -> (String, i64, i64) {
        (name.to_string(), from, to)
    }

    // Derivation: 8 Dec 2026 00:00 UTC is 1,796,688,000 s (the cut of 9 Dec starts at
    // 1,796,774,400 s, one day of 86,400 s later, as its source file states).
    // REQ: OA-REG-097
    #[test]
    fn a_window_is_read_from_a_source_file_and_an_empty_or_missing_one_is_refused() {
        let text = format!(
            "out: x\n{FROM_KEY} 1796774400000000000\n{TO_KEY} 1796860800000000000\nkept: 1\n"
        );
        assert_eq!(
            parse_window(&text),
            Ok((1_796_774_400_000_000_000, 1_796_860_800_000_000_000))
        );
        assert!(parse_window("out: x\n").is_err());
        assert!(parse_window(&format!("{FROM_KEY} 5\n{TO_KEY} 5\n")).is_err());
        assert!(parse_window(&format!("{FROM_KEY} a\n{TO_KEY} 5\n")).is_err());
    }

    // Derivation: three days that each end where the next begins are accepted; skipping a day
    // leaves a gap of one whole day (86,400 s), and a day read twice overlaps by its whole length.
    // REQ: OA-REG-097
    #[test]
    fn days_that_do_not_follow_one_another_are_refused_by_name() {
        let d8 = named("zjx-2026.12.08.oaf", DAY_8, DAY_8 + DAY);
        let d9 = named("zjx-2026.12.09.oaf", DAY_8 + DAY, DAY_8 + 2 * DAY);
        let d10 = named("zjx-2026.12.10.oaf", DAY_8 + 2 * DAY, DAY_8 + 3 * DAY);
        assert_eq!(
            check_windows(&[d8.clone(), d9.clone(), d10.clone()]),
            Ok(())
        );
        assert_eq!(check_windows(std::slice::from_ref(&d8)), Ok(()));
        let gap = check_windows(&[d8.clone(), d10.clone()]).unwrap_err();
        assert!(
            gap.contains("zjx-2026.12.08.oaf") && gap.contains("zjx-2026.12.10.oaf"),
            "{gap}"
        );
        assert!(gap.contains("a gap of 86400 s"), "{gap}");
        let overlap = check_windows(&[d8.clone(), d8.clone()]).unwrap_err();
        assert!(overlap.contains("overlap by 86400 s"), "{overlap}");
        let backwards = check_windows(&[d9, d8]).unwrap_err();
        assert!(backwards.contains("overlap"), "{backwards}");
    }

    // Derivation: the clips are checked from the `.source` file beside each. One clip needs no
    // file; two whose files say 8 Dec then 10 Dec are refused, and the same two in order with 9 Dec
    // between pass.
    // REQ: OA-REG-097
    #[test]
    fn the_clips_are_checked_from_their_source_files() {
        let dir = std::env::temp_dir().join(format!("oa-days-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name: &str, from: i64, to: i64| {
            let clip = dir.join(name);
            std::fs::write(&clip, b"").unwrap();
            std::fs::write(
                source_path(&clip),
                format!("{FROM_KEY} {from}\n{TO_KEY} {to}\n"),
            )
            .unwrap();
            clip
        };
        let a = make("a.oaf", DAY_8, DAY_8 + DAY);
        let b = make("b.oaf", DAY_8 + DAY, DAY_8 + 2 * DAY);
        let c = make("c.oaf", DAY_8 + 2 * DAY, DAY_8 + 3 * DAY);
        assert_eq!(check_consecutive(std::slice::from_ref(&a)), Ok(()));
        assert_eq!(
            check_consecutive(&[a.clone(), b.clone(), c.clone()]),
            Ok(())
        );
        let skipped = check_consecutive(&[a.clone(), c]).unwrap_err();
        assert!(
            skipped.contains("a.oaf") && skipped.contains("c.oaf"),
            "{skipped}"
        );
        let loose = dir.join("loose.oaf");
        std::fs::write(&loose, b"").unwrap();
        let missing = check_consecutive(&[a, loose]).unwrap_err();
        assert!(
            missing.contains("loose.oaf") && missing.contains("source file"),
            "{missing}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Derivation: a sealed clip's note is refused by the same guard as the clip, before it is
    // read, so the refusal comes from the guard and not from a note that is missing.
    // REQ: OA-REG-097
    #[test]
    fn a_sealed_clips_note_is_refused_by_the_guard_before_it_is_read() {
        let sealed = std::path::Path::new("/nonexistent-root/scds/rec-20261119/day2/a.oaf");
        let open = std::path::Path::new("/nonexistent-root/open/b.oaf");
        let both = check_consecutive(&[sealed.to_path_buf(), open.to_path_buf()]).unwrap_err();
        assert!(both.starts_with("a.oaf: "), "{both}");
        assert!(both.contains("refused by OA-SEAL-001"), "{both}");
        assert!(!both.contains("No such file"), "{both}");
    }
}
