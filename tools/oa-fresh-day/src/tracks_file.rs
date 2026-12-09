//! The hourly track files of a replay (`tracks-HHHH.bin.gz`, layout in
//! `oa_regional_session::whole_nas_record`), read back one update at a time.

use crate::grade::Own;
use crate::stdds_extract::GzRead;
use std::io::Read;
use std::path::{Path, PathBuf};

/// The updates of a replay in time order: an update's time in ns and its tracks by address.
pub struct Frames {
    files: std::vec::IntoIter<PathBuf>,
    raw: Vec<u8>,
    at: usize,
}

/// Opens the track files in `dir`, by hour.
pub fn read_frames(dir: &Path) -> Result<Frames, String> {
    // The guard's walk: a sealed tracks directory is refused, a sealed file inside is skipped.
    let walk = oa_sealed::walk_unsealed(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut files: Vec<PathBuf> = walk
        .files
        .into_iter()
        .filter(|p| p.parent() == Some(dir))
        .filter(|p| {
            p.file_name().is_some_and(|n| {
                n.to_string_lossy().starts_with("tracks-")
                    && n.to_string_lossy().ends_with(".bin.gz")
            })
        })
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("{}: no tracks-*.bin.gz", dir.display()));
    }
    Ok(Frames {
        files: files.into_iter(),
        raw: Vec::new(),
        at: 0,
    })
}

fn le<const N: usize>(raw: &[u8], at: usize) -> Option<[u8; N]> {
    raw.get(at..at + N)?.try_into().ok()
}

impl Iterator for Frames {
    type Item = (i64, Vec<(u32, Own)>);

    fn next(&mut self) -> Option<Self::Item> {
        while self.at >= self.raw.len() {
            let path = self.files.next()?;
            let file = oa_sealed::open(&path).ok()?;
            let mut gz = GzRead::new(file);
            self.raw.clear();
            self.at = 0;
            // A file still being written ends in a cut stream: what was flushed is read.
            let _ = gz.read_to_end(&mut self.raw);
        }
        let time_ns = i64::from_le_bytes(le::<8>(&self.raw, self.at + 4)?);
        let count = u32::from_le_bytes(le::<4>(&self.raw, self.at + 12)?) as usize;
        let mut tracks = Vec::with_capacity(count);
        let mut p = self.at + 16;
        for _ in 0..count {
            let r = self.raw.get(p..p + 28)?;
            let i = |o: usize| i32::from_le_bytes(le::<4>(r, o).unwrap_or([0; 4]));
            tracks.push((
                i(0) as u32,
                Own {
                    time_ns,
                    lat_e7: i(4),
                    lon_e7: i(8),
                    alt_ft: i(12),
                    east_mmps: i(16),
                    north_mmps: i(20),
                },
            ));
            p += 28;
        }
        self.at = p;
        Some((time_ns, tracks))
    }
}
