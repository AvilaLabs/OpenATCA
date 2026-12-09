//! `extract-stdds`: one day's STDDS capture to a compact file of the TAIS tracks inside the ZJX
//! box (docs/design/FRESH_DAY.md, "The reference files"), and the check of that file.
//!
//! The capture is a folder `rec/` of `.oaf.gz` recordings. Each TAIS record that has a position in
//! the box becomes one 48-byte record, little-endian: time (Unix ms, i64), latitude and longitude
//! (1e-7 degree, i32), altitude (feet), east and north velocity (hundredths of a knot), vertical
//! rate (feet per minute) as i32, Mode S address and track number as u32, the reported beacon
//! code as u16 (the four octal digits read as a decimal number), the `adsb` flag as u8 (0 absent,
//! 1 false, 2 true), the producing TRACON as four bytes and a zero. An absent number is the
//! type's largest value (the smallest for the signed ones, `i32::MIN`). The records are in
//! capture order, gzipped as one stream with `oa-deflate`, beside `extract.meta` that names every
//! source file with its size and SHA-256 and gives the counts and the SHA-256 of the records.
//!
//! Wall time is not read by any decision (RULESET B6).

use oa_deflate::GzipWriter;
use oa_feed::frame::Kind;
use oa_sha256::Sha256;
use oa_stdds::{new_stats, parse_message, Limits, Message};
use oa_xml::{Limits as XmlLimits, Parser};
use oa_zip::{GzipReader, InflateLimits, MAX_RATIO, RATIO_EXEMPT_BYTES};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Bytes of one record.
pub const RECORD_LEN: usize = 48;
/// The ZJX box, 1e-7 degree: the Jacksonville area with half a degree of margin (the box of the
/// adsb.lol cut: 26.5000 to 35.3556 N, 88.5250 to 76.2794 W).
pub const BOX_LAT_E7: (i32, i32) = (265_000_000, 353_556_000);
pub const BOX_LON_E7: (i32, i32) = (-885_250_000, -762_794_000);
const NONE_I32: i32 = i32::MIN;
const NONE_U32: u32 = u32::MAX;
const NONE_U16: u16 = u16::MAX;
const MAX_GZ_OUTPUT: u64 = 1 << 42;

/// One track record of the extract. A7.2: cold struct.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Track {
    pub time_ms: i64,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub alt_ft: Option<i32>,
    pub vx_e2: Option<i32>,
    pub vy_e2: Option<i32>,
    pub vvert: Option<i32>,
    pub addr: Option<u32>,
    pub track_num: Option<u32>,
    pub beacon: Option<u16>,
    pub adsb: Option<bool>,
    pub src: [u8; 4],
}

impl Track {
    pub fn encode(&self) -> [u8; RECORD_LEN] {
        let mut out = [0u8; RECORD_LEN];
        let mut at = 0usize;
        let mut put = |bytes: &[u8]| {
            for b in bytes {
                if let Some(slot) = out.get_mut(at) {
                    *slot = *b;
                }
                at += 1;
            }
        };
        put(&self.time_ms.to_le_bytes());
        put(&self.lat_e7.to_le_bytes());
        put(&self.lon_e7.to_le_bytes());
        for v in [self.alt_ft, self.vx_e2, self.vy_e2, self.vvert] {
            put(&v.unwrap_or(NONE_I32).to_le_bytes());
        }
        put(&self.addr.unwrap_or(NONE_U32).to_le_bytes());
        put(&self.track_num.unwrap_or(NONE_U32).to_le_bytes());
        put(&self.beacon.unwrap_or(NONE_U16).to_le_bytes());
        put(&[match self.adsb {
            None => 0,
            Some(false) => 1,
            Some(true) => 2,
        }]);
        put(&self.src);
        out
    }

    pub fn decode(bytes: &[u8]) -> Option<Track> {
        let i32_at = |at: usize| -> Option<i32> {
            Some(i32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
        };
        let u32_at = |at: usize| -> Option<u32> {
            Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
        };
        let some = |v: i32| (v != NONE_I32).then_some(v);
        let beacon = u16::from_le_bytes(bytes.get(36 + 4..36 + 6)?.try_into().ok()?);
        Some(Track {
            time_ms: i64::from_le_bytes(bytes.get(0..8)?.try_into().ok()?),
            lat_e7: i32_at(8)?,
            lon_e7: i32_at(12)?,
            alt_ft: some(i32_at(16)?),
            vx_e2: some(i32_at(20)?),
            vy_e2: some(i32_at(24)?),
            vvert: some(i32_at(28)?),
            addr: Some(u32_at(32)?).filter(|v| *v != NONE_U32),
            track_num: Some(u32_at(36)?).filter(|v| *v != NONE_U32),
            beacon: Some(beacon).filter(|v| *v != NONE_U16),
            adsb: match *bytes.get(42)? {
                1 => Some(false),
                2 => Some(true),
                _ => None,
            },
            src: bytes.get(43..47)?.try_into().ok()?,
        })
    }
}

/// What an extraction counted. A7.2: cold struct.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub frames: u64,
    pub damaged_frames: u64,
    pub messages: u64,
    pub tais_messages: u64,
    pub tais_records: u64,
    pub no_position: u64,
    pub outside_box: u64,
    pub in_box: u64,
    pub unreadable_messages: u64,
    /// Capture files that ended without a gzip trailer, with where they were cut and the bytes
    /// recovered after the last whole flush; their last frame is counted in `damaged_frames`.
    pub cut_files: Vec<String>,
    pub first_ms: Option<i64>,
    pub last_ms: Option<i64>,
    /// The SHA-256 of the records, in order, as hex.
    pub records_sha256: String,
}

/// The `.oaf.gz` files of `dir/rec`, by name.
pub fn source_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let rec = dir.join("rec");
    // The guard's walk: a sealed capture directory is refused, a sealed file inside is skipped.
    let walk = oa_sealed::walk_unsealed(&rec).map_err(|e| format!("{}: {e}", rec.display()))?;
    let mut files: Vec<PathBuf> = walk
        .files
        .into_iter()
        .filter(|p| p.parent() == Some(rec.as_path()))
        .filter(|p| p.to_string_lossy().ends_with(".oaf.gz"))
        .collect();
    files.sort();
    if files.is_empty() {
        return Err(format!("{}: no .oaf.gz files", rec.display()));
    }
    Ok(files)
}

/// A reader of gzip data: what the file holds, decoded as it is read.
pub(crate) struct GzRead<R: Read> {
    src: R,
    gz: GzipReader,
    ready: Vec<u8>,
    at: usize,
    chunk: Vec<u8>,
    done: bool,
}

impl<R: Read> GzRead<R> {
    pub(crate) fn new(src: R) -> Self {
        Self {
            src,
            gz: GzipReader::new(InflateLimits {
                max_output: MAX_GZ_OUTPUT,
                max_ratio: MAX_RATIO,
                ratio_exempt_bytes: RATIO_EXEMPT_BYTES,
            }),
            ready: Vec::new(),
            at: 0,
            chunk: vec![0; 1 << 16],
            done: false,
        }
    }

    /// How the stream was cut off, when it was: a capture file whose writer was stopped keeps the
    /// frames flushed before the stop and has no gzip trailer.
    pub(crate) fn cut(&self) -> Option<oa_zip::Truncated> {
        self.gz.finish().truncated
    }
}

impl<R: Read> Read for GzRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.at >= self.ready.len() {
            if self.done {
                return Ok(0);
            }
            self.ready.clear();
            self.at = 0;
            let n = self.src.read(&mut self.chunk)?;
            if n == 0 {
                self.done = true;
                continue;
            }
            let ready = &mut self.ready;
            self.gz
                .push::<()>(self.chunk.get(..n).unwrap_or(&[]), &mut |b| {
                    ready.extend_from_slice(b);
                    Ok(())
                })
                .map_err(|e| io::Error::other(format!("gzip: {e:?}")))?;
        }
        let rest = self.ready.get(self.at..).unwrap_or(&[]);
        let n = rest.len().min(buf.len());
        if let (Some(dst), Some(src)) = (buf.get_mut(..n), rest.get(..n)) {
            dst.copy_from_slice(src);
        }
        self.at += n;
        Ok(n)
    }
}

fn in_box(lat: i32, lon: i32) -> bool {
    (BOX_LAT_E7.0..=BOX_LAT_E7.1).contains(&lat) && (BOX_LON_E7.0..=BOX_LON_E7.1).contains(&lon)
}

fn src4(src: &[u8; 8]) -> [u8; 4] {
    let mut out = [0u8; 4];
    for (o, s) in out.iter_mut().zip(src.iter()) {
        *o = *s;
    }
    out
}

/// Reads every source file and hands each in-box track to `sink`, in capture order.
pub fn run(
    files: &[PathBuf],
    sink: &mut dyn FnMut(&Track) -> Result<(), String>,
) -> Result<Counts, String> {
    let mut counts = Counts::default();
    let mut parser = Parser::new(XmlLimits::default()).map_err(|e| format!("xml parser: {e:?}"))?;
    let mut stats = new_stats();
    let limits = Limits::new(oa_sealed::sealed_drop_window());
    let mut hash = Sha256::new();
    let mut failure: Option<String> = None;
    for path in files {
        let file = oa_sealed::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mut gz = GzRead::new(file);
        let bad = oa_feed::stream::read_frames(&mut gz, &mut |frame| {
            counts.frames += 1;
            if frame.kind != Kind::Message || failure.is_some() {
                return;
            }
            counts.messages += 1;
            match parse_message(&mut parser, frame.payload, &limits, &mut stats) {
                Ok(Message::Tais(m)) => {
                    counts.tais_messages += 1;
                    for r in &m.records {
                        counts.tais_records += 1;
                        let (Some(t), Some(lat), Some(lon)) = (r.mrt_time_ms, r.lat_e7, r.lon_e7)
                        else {
                            counts.no_position += 1;
                            continue;
                        };
                        if !in_box(lat, lon) {
                            counts.outside_box += 1;
                            continue;
                        }
                        counts.in_box += 1;
                        counts.first_ms = Some(counts.first_ms.map_or(t, |f| f.min(t)));
                        counts.last_ms = Some(counts.last_ms.map_or(t, |l| l.max(t)));
                        let track = Track {
                            time_ms: t,
                            lat_e7: lat,
                            lon_e7: lon,
                            alt_ft: r.reported_alt_ft,
                            vx_e2: r.vx_kt_e2,
                            vy_e2: r.vy_kt_e2,
                            vvert: r.vvert_ftmin,
                            addr: r.mode_s_addr,
                            track_num: r.track_num,
                            beacon: r.reported_beacon,
                            adsb: r.adsb,
                            src: src4(&m.src),
                        };
                        if hash.update(&track.encode()).is_err() {
                            failure = Some("the records are longer than the hash can take".into());
                            return;
                        }
                        if let Err(e) = sink(&track) {
                            failure = Some(e);
                            return;
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => counts.unreadable_messages += 1,
            }
        })
        .map_err(|e| format!("{}: {e}", path.display()))?;
        counts.damaged_frames += bad;
        if let Some(f) = failure.take() {
            return Err(f);
        }
        if let Some(cut) = gz.cut() {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
            counts.cut_files.push(format!(
                "{}\t{:?}\t{}",
                name.unwrap_or_default(),
                cut.stage,
                cut.tail_bytes
            ));
        }
    }
    counts.records_sha256 = oa_sha256::to_hex(&hash.finalize());
    Ok(counts)
}

fn create_new(path: &Path) -> Result<File, String> {
    oa_sealed::refuse(path)?;
    // seal-allow: create-new output after path refusal; write only, never reads an input
    let file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("create {}: {e}", path.display()))?;
    Ok(file)
}

fn hash_file(path: &Path) -> Result<(u64, String), String> {
    let (file, len) =
        oa_sealed::open_regular(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut file = file;
    let digest =
        oa_sha256::sha256_reader(&mut file).map_err(|e| format!("{}: {e:?}", path.display()))?;
    Ok((len, oa_sha256::to_hex(&digest)))
}

fn meta_text(files: &[PathBuf], counts: &Counts) -> Result<String, String> {
    let mut out = String::new();
    for path in files {
        let (len, sha) = hash_file(path)?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        out.push_str(&format!("source\t{name}\t{len}\t{sha}\n"));
    }
    for cut in &counts.cut_files {
        out.push_str(&format!("cut\t{cut}\n"));
    }
    for (k, v) in [
        ("frames", counts.frames),
        ("damaged_frames", counts.damaged_frames),
        ("messages", counts.messages),
        ("unreadable_messages", counts.unreadable_messages),
        ("tais_messages", counts.tais_messages),
        ("tais_records", counts.tais_records),
        ("no_position", counts.no_position),
        ("outside_box", counts.outside_box),
        ("records", counts.in_box),
    ] {
        out.push_str(&format!("{k}\t{v}\n"));
    }
    out.push_str(&format!(
        "first_ms\t{}\nlast_ms\t{}\nrecords_sha256\t{}\n",
        counts.first_ms.unwrap_or(0),
        counts.last_ms.unwrap_or(0),
        counts.records_sha256
    ));
    Ok(out)
}

/// Extracts the capture in `input` (a day's folder with `rec/`) into the new folder `out`:
/// `tracks.bin.gz` and `extract.meta`.
pub fn extract(input: &Path, out: &Path) -> Result<Counts, String> {
    let files = source_files(input)?;
    std::fs::create_dir(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut file = create_new(&out.join("tracks.bin.gz"))?;
    let mut gz = GzipWriter::new(6);
    let counts = run(&files, &mut |t| {
        gz.write(&t.encode(), &mut |b| file.write_all(b))
            .map_err(|e| format!("write: {e}"))
    })?;
    gz.finish(&mut |b| file.write_all(b))
        .map_err(|e| format!("write: {e}"))?;
    file.sync_all().map_err(|e| format!("sync: {e}"))?;
    let meta = meta_text(&files, &counts)?;
    let mut m = create_new(&out.join("extract.meta"))?;
    m.write_all(meta.as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    m.sync_all().map_err(|e| format!("sync: {e}"))?;
    Ok(counts)
}

/// Checks the extract in `out` against the capture in `input`, by reading both again: the
/// sources are the sizes and hashes the meta names, the capture parsed anew gives the same
/// counts and the same records hash, and the file decodes whole to as many records, in the box,
/// with that hash. Returns the lines that say what was checked.
pub fn check(input: &Path, out: &Path) -> Result<Vec<String>, String> {
    let files = source_files(input)?;
    // seal-allow: reads back the extract.meta this run wrote in its own output directory
    let meta = std::fs::read_to_string(out.join("extract.meta"))
        .map_err(|e| format!("extract.meta: {e}"))?;
    let now = meta_text(&files, &run(&files, &mut |_| Ok(()))?)?;
    if now != meta {
        let line = meta
            .lines()
            .zip(now.lines())
            .find(|(a, b)| a != b)
            .map_or(String::from("a different number of lines"), |(a, b)| {
                format!("meta says {a:?}, a new read gives {b:?}")
            });
        return Err(format!("the extract does not match the capture: {line}"));
    }
    let file = oa_sealed::open(&out.join("tracks.bin.gz")).map_err(|e| e.to_string())?;
    let mut gz = GzRead::new(file);
    let mut hash = Sha256::new();
    let mut records = 0u64;
    let mut buf = [0u8; RECORD_LEN];
    loop {
        let mut have = 0usize;
        while have < RECORD_LEN {
            let n = gz
                .read(buf.get_mut(have..).unwrap_or(&mut []))
                .map_err(|e| format!("tracks.bin.gz: {e}"))?;
            if n == 0 {
                break;
            }
            have += n;
        }
        if have == 0 {
            break;
        }
        if have < RECORD_LEN {
            return Err("tracks.bin.gz ends inside a record".into());
        }
        let t = Track::decode(&buf).ok_or("a record does not decode")?;
        if !in_box(t.lat_e7, t.lon_e7) {
            return Err(format!("record {records} is outside the box"));
        }
        let _ = hash.update(&buf);
        records += 1;
    }
    if gz.cut().is_some() {
        return Err("tracks.bin.gz is cut off".into());
    }
    let sha = oa_sha256::to_hex(&hash.finalize());
    let wanted = meta
        .lines()
        .find_map(|l| l.strip_prefix("records_sha256\t"))
        .unwrap_or("");
    if sha != wanted {
        return Err(format!(
            "tracks.bin.gz holds records of hash {sha}, not {wanted}"
        ));
    }
    Ok(vec![
        format!(
            "{} source files: sizes and SHA-256 match the meta",
            files.len()
        ),
        format!("capture parsed again: every count and the records hash match the meta"),
        format!("tracks.bin.gz decodes whole to {records} records in the box with hash {sha}"),
    ])
}

/// Every track of the extract in `dir`, in file order.
pub fn read_tracks(dir: &Path) -> Result<Vec<Track>, String> {
    let file = oa_sealed::open(&dir.join("tracks.bin.gz")).map_err(|e| e.to_string())?;
    let mut gz = GzRead::new(file);
    let mut out = Vec::new();
    let mut buf = vec![0u8; RECORD_LEN * 4096];
    let mut held = 0usize;
    loop {
        let n = gz
            .read(buf.get_mut(held..).unwrap_or(&mut []))
            .map_err(|e| format!("tracks.bin.gz: {e}"))?;
        held += n;
        let whole = held / RECORD_LEN * RECORD_LEN;
        for rec in buf.get(..whole).unwrap_or(&[]).chunks_exact(RECORD_LEN) {
            out.push(Track::decode(rec).ok_or("a record does not decode")?);
        }
        buf.copy_within(whole..held, 0);
        held -= whole;
        if n == 0 {
            break;
        }
    }
    if held != 0 {
        return Err("tracks.bin.gz ends inside a record".into());
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    // REQ: OA-REG-097
    #[test]
    fn a_record_encodes_to_48_bytes_and_decodes_to_itself_and_an_absent_number_stays_absent() {
        let t = Track {
            time_ms: 1_765_000_000_123,
            lat_e7: 301_234_567,
            lon_e7: -815_000_001,
            alt_ft: Some(35_000),
            vx_e2: Some(36_800),
            vy_e2: Some(-12_200),
            vvert: None,
            addr: Some(0xA1B2C3),
            track_num: None,
            beacon: Some(1200),
            adsb: Some(true),
            src: *b"JAX\0",
        };
        let bytes = t.encode();
        assert_eq!(bytes.len(), RECORD_LEN);
        assert_eq!(Track::decode(&bytes), Some(t));
        let bare = Track {
            alt_ft: None,
            addr: None,
            beacon: None,
            adsb: None,
            ..t
        };
        assert_eq!(Track::decode(&bare.encode()), Some(bare));
    }

    // REQ: OA-REG-097
    #[test]
    fn the_box_has_its_edges_in_and_a_step_past_them_out() {
        assert!(in_box(BOX_LAT_E7.0, BOX_LON_E7.0));
        assert!(in_box(BOX_LAT_E7.1, BOX_LON_E7.1));
        assert!(!in_box(BOX_LAT_E7.0 - 1, BOX_LON_E7.0));
        assert!(!in_box(BOX_LAT_E7.1, BOX_LON_E7.1 + 1));
    }
}
