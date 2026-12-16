//! Reads the session's record files while the session writes them (`whole_nas_record.rs`):
//! `tracks-HHHH.bin.gz` (a block per update, flushed each second) and, with `--open-alerts`,
//! `open-alerts.tsv` (a line per update).

use oa_zip::{GzipReader, InflateLimits, MAX_RATIO, RATIO_EXEMPT_BYTES};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// One track of the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MTrack {
    pub addr: u32,
    pub lat_e7: i64,
    pub lon_e7: i64,
    pub alt_ft: Option<i64>,
    pub flags: u16,
}

impl MTrack {
    /// The tracker's coast flag (`O_COAST`).
    pub fn coasting(&self) -> bool {
        self.flags & 1 != 0
    }
}

/// One update of the session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MFrame {
    pub index: u32,
    pub time_ms: i64,
    pub tracks: Vec<MTrack>,
    /// Open conflict-alert pairs, ordered `(low, high)`; `None` when the session was not asked to
    /// write them.
    pub pairs: Option<Vec<(u32, u32)>>,
}

const MAX_GZ_OUTPUT: u64 = 1 << 42;
const BLOCK_HEADER: usize = 16;
const RECORD: usize = 28;
/// A block claiming more tracks than this is not read: the file is not the session's.
const MAX_TRACKS: usize = 100_000;

fn le<const N: usize>(raw: &[u8], at: usize) -> Option<[u8; N]> {
    raw.get(at..at + N)?.try_into().ok()
}

/// The tail of a session's record directory.
pub struct MainTail {
    dir: PathBuf,
    want_open: bool,
    file_no: u32,
    file: Option<(File, GzipReader)>,
    raw: Vec<u8>,
    at: usize,
    open_file: Option<File>,
    open_text: Vec<u8>,
    tracks: BTreeMap<u32, MFrame>,
    opens: BTreeMap<u32, Vec<(u32, u32)>>,
    /// Frames ready, in update order.
    ready: Vec<MFrame>,
    pub bytes_read: u64,
    pub bad_blocks: u64,
}

impl MainTail {
    /// Follows the files of `dir`. With `want_open` a frame is ready only when its open-alerts line
    /// has been read too.
    pub fn new(dir: &Path, want_open: bool) -> Self {
        Self {
            dir: dir.to_path_buf(),
            want_open,
            file_no: 0,
            file: None,
            raw: Vec::new(),
            at: 0,
            open_file: None,
            open_text: Vec::new(),
            tracks: BTreeMap::new(),
            opens: BTreeMap::new(),
            ready: Vec::new(),
            bytes_read: 0,
            bad_blocks: 0,
        }
    }

    fn track_path(&self, n: u32) -> PathBuf {
        self.dir.join(format!("tracks-{n:04}.bin.gz"))
    }

    fn new_reader() -> GzipReader {
        GzipReader::new(InflateLimits {
            max_output: MAX_GZ_OUTPUT,
            max_ratio: MAX_RATIO,
            ratio_exempt_bytes: RATIO_EXEMPT_BYTES,
        })
    }

    /// Reads what has been written since the last call. Returns the number of bytes read.
    pub fn poll(&mut self) -> Result<u64, String> {
        let before = self.bytes_read;
        self.poll_tracks()?;
        self.poll_open()?;
        self.parse_blocks();
        self.collect();
        Ok(self.bytes_read - before)
    }

    fn poll_tracks(&mut self) -> Result<(), String> {
        if self.file.is_none() {
            let path = self.track_path(self.file_no);
            match oa_sealed::open(&path) {
                Ok(f) => self.file = Some((f, Self::new_reader())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let Some((file, gz)) = self.file.as_mut() else {
                return Ok(());
            };
            let n = file
                .read(&mut buf)
                .map_err(|e| format!("tracks file: {e}"))?;
            if n == 0 {
                // At the end of what is written. When the next hour's file exists this one is done.
                if self.track_path(self.file_no + 1).exists() {
                    self.file = None;
                    self.file_no += 1;
                    return self.poll_tracks();
                }
                return Ok(());
            }
            self.bytes_read += n as u64;
            let raw = &mut self.raw;
            gz.push::<()>(buf.get(..n).unwrap_or(&[]), &mut |b| {
                raw.extend_from_slice(b);
                Ok(())
            })
            .map_err(|e| format!("tracks file gzip: {e:?}"))?;
        }
    }

    fn poll_open(&mut self) -> Result<(), String> {
        if !self.want_open {
            return Ok(());
        }
        if self.open_file.is_none() {
            let path = self.dir.join("open-alerts.tsv");
            match oa_sealed::open(&path) {
                Ok(f) => self.open_file = Some(f),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                Err(e) => return Err(format!("{}: {e}", path.display())),
            }
        }
        if let Some(f) = self.open_file.as_mut() {
            let n = f
                .read_to_end(&mut self.open_text)
                .map_err(|e| format!("open-alerts.tsv: {e}"))?;
            self.bytes_read += n as u64;
        }
        while let Some(nl) = self.open_text.iter().position(|&b| b == b'\n') {
            let line: Vec<u8> = self.open_text.drain(..=nl).collect();
            let text = String::from_utf8_lossy(&line);
            let mut f = text.trim_end().split('\t');
            let (Some(index), Some(_time), Some(count)) = (
                f.next().and_then(|v| v.parse::<u32>().ok()),
                f.next(),
                f.next().and_then(|v| v.parse::<usize>().ok()),
            ) else {
                self.bad_blocks += 1;
                continue;
            };
            let pairs: Vec<(u32, u32)> = f
                .filter_map(|p| {
                    let (a, b) = p.split_once('-')?;
                    let (a, b): (u32, u32) = (a.parse().ok()?, b.parse().ok()?);
                    Some((a.min(b), a.max(b)))
                })
                .collect();
            if pairs.len() != count {
                self.bad_blocks += 1;
                continue;
            }
            self.opens.insert(index, pairs);
        }
        Ok(())
    }

    fn parse_blocks(&mut self) {
        loop {
            let rest = self.raw.get(self.at..).unwrap_or(&[]);
            let (Some(index), Some(time), Some(count)) =
                (le::<4>(rest, 0), le::<8>(rest, 4), le::<4>(rest, 12))
            else {
                break;
            };
            let count = u32::from_le_bytes(count) as usize;
            if count > MAX_TRACKS {
                self.bad_blocks += 1;
                // Not the session's file: stop reading it rather than guess where blocks begin.
                self.at = self.raw.len();
                break;
            }
            let Some(body) = rest.get(BLOCK_HEADER..BLOCK_HEADER + count * RECORD) else {
                break;
            };
            let mut tracks = Vec::with_capacity(count);
            for r in body.chunks_exact(RECORD) {
                let i = |o: usize| i32::from_le_bytes(le::<4>(r, o).unwrap_or([0; 4]));
                let flags = u16::from_le_bytes(le::<2>(r, 24).unwrap_or([0; 2]));
                let alt = i(12);
                tracks.push(MTrack {
                    addr: i(0) as u32,
                    lat_e7: i64::from(i(4)),
                    lon_e7: i64::from(i(8)),
                    // `O_HAS_ALT` is bit 1 of the flags.
                    alt_ft: (flags & 2 != 0).then_some(i64::from(alt)),
                    flags,
                });
            }
            let index = u32::from_le_bytes(index);
            let time_ms = i64::from_le_bytes(time).div_euclid(1_000_000);
            self.tracks.insert(
                index,
                MFrame {
                    index,
                    time_ms,
                    tracks,
                    pairs: None,
                },
            );
            self.at += BLOCK_HEADER + count * RECORD;
        }
        if self.at > 0 && self.at >= self.raw.len() / 2 {
            self.raw.drain(..self.at);
            self.at = 0;
        }
    }

    fn collect(&mut self) {
        while let Some((&index, _)) = self.tracks.iter().next() {
            if self.want_open && !self.opens.contains_key(&index) {
                break;
            }
            let Some(mut frame) = self.tracks.remove(&index) else {
                break;
            };
            if self.want_open {
                frame.pairs = self.opens.remove(&index);
            }
            self.ready.push(frame);
        }
    }

    /// The frames read since the last call, in update order.
    pub fn take(&mut self) -> Vec<MFrame> {
        std::mem::take(&mut self.ready)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;
    use oa_deflate::GzipWriter;
    use std::io::Write;

    /// One update's block as the session writes it.
    pub(crate) fn block(index: u32, time_ns: i64, tracks: &[(u32, i32, i32, i32, u16)]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&index.to_le_bytes());
        b.extend_from_slice(&time_ns.to_le_bytes());
        b.extend_from_slice(&(tracks.len() as u32).to_le_bytes());
        for &(addr, lat, lon, alt, flags) in tracks {
            for v in [addr as i32, lat, lon, alt, 0, 0] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            b.extend_from_slice(&flags.to_le_bytes());
            b.extend_from_slice(&[0, 0]);
        }
        b
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("oa-dis-compare-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    // Once per process: the tests run in parallel, and a second write of the marker truncates it
    // while another test's sealed check reads it, which reads as a data root that does not resolve.
    fn setup_root() {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            let root =
                std::env::temp_dir().join(format!("oa-dis-compare-root-{}", std::process::id()));
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(root.join(".openatca-data-root"), b"openatca-data-root-v1\n").unwrap();
            std::env::set_var("OPENATCA_DATA", &root);
        });
    }

    // Derivation: a track file written as the session writes it (one sync flush per update, no
    // trailer yet) is read update by update while it grows: after the first update is flushed one
    // frame is ready with its tracks and its altitude present only where the has-altitude flag
    // (bit 1) says; after the second update is appended a second frame comes. Nothing is invented.
    // REQ: OA-DIS-014
    #[test]
    fn a_growing_track_file_is_read_update_by_update() {
        setup_root();
        let d = dir("grow");
        let mut f = File::create(d.join("tracks-0000.bin.gz")).unwrap();
        let mut gz = GzipWriter::new(1);
        let write = |gz: &mut GzipWriter, bytes: &[u8], f: &mut File| {
            gz.write::<std::io::Error>(bytes, &mut |b| f.write_all(b))
                .unwrap();
            gz.flush::<std::io::Error>(&mut |b| f.write_all(b)).unwrap();
        };
        let mut tail = MainTail::new(&d, false);
        assert!(tail.poll().is_ok());
        assert!(tail.take().is_empty());
        write(
            &mut gz,
            &block(
                0,
                1_800_000_001_000_000_000,
                &[
                    (0xa00001, 300_000_000, -820_000_000, 35_000, 2 | 1),
                    (0xa00002, 301_000_000, -820_000_000, 0, 0),
                ],
            ),
            &mut f,
        );
        tail.poll().unwrap();
        let got = tail.take();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].time_ms, 1_800_000_001_000);
        assert_eq!(got[0].tracks[0].alt_ft, Some(35_000));
        assert!(got[0].tracks[0].coasting());
        assert_eq!(got[0].tracks[1].alt_ft, None);
        write(&mut gz, &block(1, 1_800_000_002_000_000_000, &[]), &mut f);
        tail.poll().unwrap();
        assert_eq!(tail.take().len(), 1);
        std::fs::remove_dir_all(&d).unwrap();
    }

    // Derivation: when the open-alerts file is wanted, a frame is held until its line has arrived and
    // carries the pairs ordered low first; a line whose count does not match its pairs is counted bad
    // and does not release a frame.
    // REQ: OA-DIS-014
    #[test]
    fn a_frame_waits_for_its_open_alert_line() {
        setup_root();
        let d = dir("open");
        let mut f = File::create(d.join("tracks-0000.bin.gz")).unwrap();
        let mut gz = GzipWriter::new(1);
        let b = block(
            0,
            1_800_000_001_000_000_000,
            &[(1, 300_000_000, -820_000_000, 0, 0)],
        );
        gz.write::<std::io::Error>(&b, &mut |x| f.write_all(x))
            .unwrap();
        gz.flush::<std::io::Error>(&mut |x| f.write_all(x)).unwrap();
        let mut tail = MainTail::new(&d, true);
        tail.poll().unwrap();
        assert!(tail.take().is_empty());
        std::fs::write(
            d.join("open-alerts.tsv"),
            "0\t1800000001000000000\t2\t22-11\n",
        )
        .unwrap();
        tail.poll().unwrap();
        assert!(tail.take().is_empty());
        assert_eq!(tail.bad_blocks, 1);
        // seal-allow: test appends to a file it wrote in its temp dir
        let mut open = std::fs::OpenOptions::new()
            .append(true)
            .open(d.join("open-alerts.tsv"))
            .unwrap();
        open.write_all(b"0\t1800000001000000000\t1\t22-11\n")
            .unwrap();
        tail.poll().unwrap();
        let got = tail.take();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].pairs, Some(vec![(11, 22)]));
        std::fs::remove_dir_all(&d).unwrap();
    }

    // Derivation: when the next hour's file appears the reader finishes the old one and goes on with
    // the new one, so updates 0 and 1 (hour 0) and 2 (hour 1) all arrive in order.
    // REQ: OA-DIS-014
    #[test]
    fn the_next_hours_file_is_followed() {
        setup_root();
        let d = dir("hours");
        for (n, idx) in [(0u32, vec![0u32, 1]), (1, vec![2])] {
            let mut f = File::create(d.join(format!("tracks-{n:04}.bin.gz"))).unwrap();
            let mut gz = GzipWriter::new(1);
            for i in idx {
                let b = block(i, (1_800_000_000 + i64::from(i)) * 1_000_000_000, &[]);
                gz.write::<std::io::Error>(&b, &mut |x| f.write_all(x))
                    .unwrap();
            }
            gz.finish::<std::io::Error>(&mut |x| f.write_all(x))
                .unwrap();
        }
        let mut tail = MainTail::new(&d, false);
        tail.poll().unwrap();
        let got = tail.take();
        assert_eq!(
            got.iter().map(|g| g.index).collect::<Vec<_>>(),
            vec![0, 1, 2]
        );
        std::fs::remove_dir_all(&d).unwrap();
    }
}
