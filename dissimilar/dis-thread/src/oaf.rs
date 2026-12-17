//! The input: OAF1 frames holding ADS-B report payloads (DIS-1, DIS-2). Written from the format
//! pages `docs/FEED_FRAMES.md` and `docs/ADSB_PAYLOAD.md`, with no code of the main workspace.

/// Largest payload a frame may announce.
pub const MAX_PAYLOAD: usize = 4_194_304;
/// Bytes before the payload.
pub const HEADER_LEN: usize = 36;
/// Frame size beyond the payload (header and CRC).
pub const OVERHEAD: usize = HEADER_LEN + 4;

/// One decoded ADS-B report. Absent values are `None`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub addr: u32,
    pub lat_e7: i32,
    pub lon_e7: i32,
    pub baro_ft: Option<i32>,
    pub vrate_fpm: Option<i32>,
    pub time_ms: i64,
    pub gs_tenth_kt: Option<u16>,
    pub track_tenth: Option<u16>,
    pub stale: bool,
    pub ground: bool,
    pub source: u8,
    pub nic: Option<u8>,
    pub nac_p: Option<u8>,
    pub nac_v: Option<u8>,
    /// Mode 3/A code, the four octal digits read as a decimal number (`1200` is 1200).
    pub squawk: Option<u16>,
}

/// Counts of what the reader saw and refused. Every field only grows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReadCounts {
    pub frames: u64,
    pub bytes_discarded: u64,
    pub frames_not_message: u64,
    pub payloads_refused: u64,
    pub payloads_not_ads: u64,
    pub records: u64,
    pub records_dropped: u64,
}

/// CRC-32 (IEEE 802.3, the one in ZIP), by a table built on first use.
pub fn crc32(data: &[u8]) -> u32 {
    let table = crc_table();
    let mut c = 0xFFFF_FFFFu32;
    for &b in data {
        let idx = ((c ^ u32::from(b)) & 0xFF) as usize;
        c = table.get(idx).copied().unwrap_or(0) ^ (c >> 8);
    }
    !c
}

fn crc_table() -> &'static [u32; 256] {
    static T: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    T.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, slot) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 {
                    0xEDB8_8320 ^ (c >> 1)
                } else {
                    c >> 1
                };
            }
            *slot = c;
        }
        t
    })
}

fn le_u16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}
fn le_u32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn le_i32(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}
fn le_i64(b: &[u8], at: usize) -> Option<i64> {
    Some(i64::from_le_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// What one look at the front of the buffer found.
#[derive(Debug, PartialEq, Eq)]
pub enum Step {
    /// A good frame of `len` bytes holding this payload range.
    Frame { len: usize, kind: u8, flags: u8 },
    /// The bytes so far are the start of a frame; read more.
    NeedMore,
    /// Not a frame: discard one byte.
    Bad,
}

/// Looks at the front of `buf` for a frame.
pub fn look(buf: &[u8]) -> Step {
    if buf.len() < 4 {
        // Fewer than four bytes can still be a prefix of the magic.
        return if b"OAF1".starts_with(buf) {
            Step::NeedMore
        } else {
            Step::Bad
        };
    }
    if buf.get(..4) != Some(b"OAF1") {
        return Step::Bad;
    }
    if buf.len() < HEADER_LEN {
        return Step::NeedMore;
    }
    let kind = buf.get(4).copied().unwrap_or(0);
    let flags = buf.get(5).copied().unwrap_or(0);
    if !(1..=3).contains(&kind) || le_u16(buf, 6) != Some(0) {
        return Step::Bad;
    }
    let plen = le_u32(buf, 32).unwrap_or(u32::MAX) as usize;
    if plen > MAX_PAYLOAD {
        return Step::Bad;
    }
    // A frame of this stream holds an ADS payload whose length follows from its own header. Checking
    // that as soon as the header is in keeps a damaged length field from making the reader wait for
    // megabytes of the frames behind it.
    if kind == 1 && buf.len() >= HEADER_LEN + 16 {
        let p = buf.get(HEADER_LEN..HEADER_LEN + 16).unwrap_or(&[]);
        let rec = match p.get(..4) {
            Some(b"ADS3" | b"ADS2") => 80usize,
            Some(b"ADS1") => 64usize,
            _ => return Step::Bad,
        };
        let count = le_u32(p, 8).unwrap_or(u32::MAX) as usize;
        if le_u16(p, 4) != Some(rec as u16) || count > 60_000 || plen != 16 + rec * count {
            return Step::Bad;
        }
    }
    let total = plen + OVERHEAD;
    if buf.len() < total {
        return Step::NeedMore;
    }
    let body = buf.get(..total - 4).unwrap_or(&[]);
    if le_u32(buf, total - 4) != Some(crc32(body)) {
        return Step::Bad;
    }
    Step::Frame {
        len: total,
        kind,
        flags,
    }
}

/// The payload bytes of a frame that `look` accepted.
pub fn payload(frame: &[u8]) -> &[u8] {
    frame
        .get(HEADER_LEN..frame.len().saturating_sub(4))
        .unwrap_or(&[])
}

/// Decodes a payload into reports, counting what it refuses.
pub fn decode_payload(p: &[u8], counts: &mut ReadCounts, out: &mut Vec<Report>) {
    let (rec_len, max, has_measure) = match p.get(..4) {
        Some(b"ADS3" | b"ADS2") => (80usize, 50_000u32, true),
        Some(b"ADS1") => (64usize, 60_000u32, false),
        _ => {
            counts.payloads_not_ads += 1;
            return;
        }
    };
    let _ = has_measure;
    let count = le_u32(p, 8).unwrap_or(u32::MAX);
    let ok = le_u16(p, 4) == Some(rec_len as u16)
        && le_u16(p, 6) == Some(0)
        && le_u32(p, 12) == Some(0)
        && count <= max
        && p.len() == 16 + rec_len * count as usize;
    if !ok {
        counts.payloads_refused += 1;
        return;
    }
    for i in 0..count as usize {
        counts.records += 1;
        let r = p
            .get(16 + i * rec_len..16 + (i + 1) * rec_len)
            .unwrap_or(&[]);
        match record(r) {
            Some(rep) => out.push(rep),
            None => counts.records_dropped += 1,
        }
    }
}

fn record(r: &[u8]) -> Option<Report> {
    let lat = le_i32(r, 4)?;
    let lon = le_i32(r, 8)?;
    let flags = *r.get(38)?;
    if !(-900_000_000..=900_000_000).contains(&lat)
        || !(-1_800_000_000..=1_800_000_000).contains(&lon)
        || flags & 0xE0 != 0
    {
        return None;
    }
    let absent = i32::MIN;
    let opt_i32 = |v: i32| if v == absent { None } else { Some(v) };
    let opt_u16 = |v: u16| if v == 65535 { None } else { Some(v) };
    let opt_u8 = |v: u8| if v == 255 { None } else { Some(v) };
    let time_ns = le_i64(r, 24)?;
    Some(Report {
        addr: le_u32(r, 0)?,
        lat_e7: lat,
        lon_e7: lon,
        baro_ft: opt_i32(le_i32(r, 12)?),
        vrate_fpm: opt_i32(le_i32(r, 20)?),
        time_ms: time_ns.div_euclid(1_000_000),
        gs_tenth_kt: opt_u16(le_u16(r, 32)?),
        track_tenth: opt_u16(le_u16(r, 34)?).filter(|t| *t < 3600),
        stale: flags & 1 != 0,
        ground: flags & 0x10 != 0,
        source: *r.get(39)?,
        nic: opt_u8(*r.get(49)?),
        nac_p: opt_u8(*r.get(50)?),
        nac_v: opt_u8(*r.get(51)?),
        squawk: opt_u16(le_u16(r, 36)?),
    })
}

/// Builds one frame around a payload; used by the vector builder, the drill's poison and the tests.
pub fn encode_frame(seq: u64, recv_ns: i64, payload: &[u8]) -> Vec<u8> {
    let mut f = Vec::with_capacity(payload.len() + OVERHEAD);
    f.extend_from_slice(b"OAF1");
    f.push(1);
    f.push(2);
    f.extend_from_slice(&[0, 0]);
    f.extend_from_slice(&seq.to_le_bytes());
    f.extend_from_slice(&recv_ns.to_le_bytes());
    f.extend_from_slice(&(recv_ns / 1_000_000).to_le_bytes());
    f.extend_from_slice(
        &u32::try_from(payload.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    f.extend_from_slice(payload);
    let crc = crc32(&f);
    f.extend_from_slice(&crc.to_le_bytes());
    f
}

/// Builds an `ADS3` payload from reports (the measurement bytes this thread does not read are zero
/// or absent).
pub fn encode_payload(reports: &[Report]) -> Vec<u8> {
    let mut p = Vec::with_capacity(16 + 80 * reports.len());
    p.extend_from_slice(b"ADS3");
    p.extend_from_slice(&80u16.to_le_bytes());
    p.extend_from_slice(&[0, 0]);
    p.extend_from_slice(&u32::try_from(reports.len()).unwrap_or(0).to_le_bytes());
    p.extend_from_slice(&[0, 0, 0, 0]);
    for r in reports {
        let mut b = [0u8; 80];
        let mut put = |at: usize, v: &[u8]| {
            if let Some(s) = b.get_mut(at..at + v.len()) {
                s.copy_from_slice(v);
            }
        };
        put(0, &r.addr.to_le_bytes());
        put(4, &r.lat_e7.to_le_bytes());
        put(8, &r.lon_e7.to_le_bytes());
        put(12, &r.baro_ft.unwrap_or(i32::MIN).to_le_bytes());
        put(16, &i32::MIN.to_le_bytes());
        put(20, &r.vrate_fpm.unwrap_or(i32::MIN).to_le_bytes());
        put(24, &(r.time_ms * 1_000_000).to_le_bytes());
        put(32, &r.gs_tenth_kt.unwrap_or(65535).to_le_bytes());
        put(34, &r.track_tenth.unwrap_or(65535).to_le_bytes());
        put(36, &r.squawk.unwrap_or(65535).to_le_bytes());
        put(38, &[u8::from(r.stale) | (u8::from(r.ground) << 4)]);
        put(39, &[r.source]);
        put(49, &[r.nic.unwrap_or(255)]);
        put(50, &[r.nac_p.unwrap_or(255)]);
        put(51, &[r.nac_v.unwrap_or(255)]);
        for at in [52, 53, 54, 55, 56] {
            put(at, &[255]);
        }
        for at in [57, 59, 61, 63, 65, 67, 69] {
            put(at, &65535u16.to_le_bytes());
        }
        for at in [71, 73, 75, 77] {
            put(at, &i16::MIN.to_le_bytes());
        }
        p.extend_from_slice(&b);
    }
    p
}

/// A frame reader over a byte buffer that more bytes are appended to. It yields reports and keeps
/// the counts.
#[derive(Default)]
pub struct FrameReader {
    buf: Vec<u8>,
    pos: usize,
    pub counts: ReadCounts,
}

impl FrameReader {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds input bytes.
    pub fn push(&mut self, bytes: &[u8]) {
        if self.pos > 0 && self.pos >= self.buf.len() / 2 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    /// The next good frame's reports, or `None` when more bytes are needed. A frame with no usable
    /// payload gives an empty list; `frames` counts every good frame.
    pub fn next_frame(&mut self) -> Option<Vec<Report>> {
        loop {
            let rest = self.buf.get(self.pos..).unwrap_or(&[]);
            if rest.is_empty() {
                return None;
            }
            match look(rest) {
                Step::NeedMore => return None,
                Step::Bad => {
                    self.pos += 1;
                    self.counts.bytes_discarded += 1;
                }
                Step::Frame { len, kind, flags } => {
                    let frame = rest.get(..len).unwrap_or(&[]);
                    let mut out = Vec::new();
                    self.counts.frames += 1;
                    if kind != 1 || flags & 2 == 0 {
                        self.counts.frames_not_message += 1;
                    } else {
                        decode_payload(payload(frame), &mut self.counts, &mut out);
                    }
                    self.pos += len;
                    return Some(out);
                }
            }
        }
    }

    /// At the end of input: bytes of an unfinished frame are counted as discarded.
    pub fn finish(&mut self) {
        let rest = self.buf.len().saturating_sub(self.pos);
        self.counts.bytes_discarded += rest as u64;
        self.pos = self.buf.len();
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]
    use super::*;

    fn rep(addr: u32, t: i64) -> Report {
        Report {
            addr,
            lat_e7: 300_000_000,
            lon_e7: -820_000_000,
            baro_ft: Some(35_000),
            vrate_fpm: Some(0),
            time_ms: t,
            gs_tenth_kt: Some(4500),
            track_tenth: Some(900),
            stale: false,
            ground: false,
            source: 0,
            nic: Some(8),
            nac_p: Some(9),
            nac_v: Some(1),
            squawk: None,
        }
    }

    // Derivation: the CRC-32 of "123456789" is 0xCBF43926 (the catalogue check value of the IEEE
    // polynomial, also the value ZIP gives).
    // REQ: OA-DIS-001
    #[test]
    fn crc_check_value() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
    }

    // Derivation: a frame built around two reports reads back as the same two reports, from one
    // push or from one byte at a time.
    // REQ: OA-DIS-001
    #[test]
    fn a_frame_round_trips_in_any_chunking() {
        let reports = vec![rep(0xA0_0001, 1_000), rep(0xA0_0002, 1_500)];
        let f = encode_frame(0, 1_000_000_000, &encode_payload(&reports));
        let mut a = FrameReader::new();
        a.push(&f);
        assert_eq!(a.next_frame().unwrap(), reports);
        assert!(a.next_frame().is_none());
        let mut b = FrameReader::new();
        let mut got = None;
        for byte in &f {
            b.push(&[*byte]);
            if let Some(r) = b.next_frame() {
                got = Some(r);
            }
        }
        assert_eq!(got.unwrap(), reports);
        assert_eq!(b.counts.bytes_discarded, 0);
    }

    // Derivation: the squawk is the four octal digits read as a decimal number at record offset 36:
    // 1200 is written as 1200 and read as 1200, and 65535 is absent.
    // REQ: OA-DIS-021
    #[test]
    fn the_squawk_is_read_and_absent_is_none() {
        let mut r = rep(9, 5);
        r.squawk = Some(1200);
        let mut p = encode_payload(&[r, rep(10, 5)]);
        assert_eq!(&p[16 + 36..16 + 38], &1200u16.to_le_bytes());
        assert_eq!(&p[16 + 80 + 36..16 + 80 + 38], &65535u16.to_le_bytes());
        let (mut counts, mut out) = (ReadCounts::default(), Vec::new());
        decode_payload(&p, &mut counts, &mut out);
        assert_eq!((out[0].squawk, out[1].squawk), (Some(1200), None));
        p[16 + 36..16 + 38].copy_from_slice(&7777u16.to_le_bytes());
        out.clear();
        decode_payload(&p, &mut counts, &mut out);
        assert_eq!(out[0].squawk, Some(7777));
    }

    // Derivation: a frame with one payload byte changed fails the CRC; the reader discards bytes
    // one at a time, finds the next good frame and counts every byte it threw away.
    // REQ: OA-DIS-001
    #[test]
    fn a_damaged_frame_is_skipped_and_the_next_one_is_read() {
        let good = encode_frame(1, 2_000_000_000, &encode_payload(&[rep(0xA0_0003, 2_000)]));
        let mut bad = encode_frame(0, 1_000_000_000, &encode_payload(&[rep(0xA0_0001, 1_000)]));
        bad[50] ^= 0x55;
        let bad_len = bad.len() as u64;
        let mut r = FrameReader::new();
        r.push(&bad);
        r.push(&good);
        let got = r.next_frame().unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].addr, 0xA0_0003);
        assert_eq!(r.counts.bytes_discarded, bad_len);
        assert_eq!(r.counts.frames, 1);
    }

    // Derivation: each way a header can be wrong (reserved bytes, kind 0, a length over 4 MiB) is
    // refused as a frame start.
    // REQ: OA-DIS-001
    #[test]
    fn bad_headers_are_not_frames() {
        let good = encode_frame(0, 0, &[]);
        assert!(matches!(look(&good), Step::Frame { .. }));
        let mut a = good.clone();
        a[6] = 1;
        assert_eq!(look(&a), Step::Bad);
        let mut b = good.clone();
        b[4] = 0;
        assert_eq!(look(&b), Step::Bad);
        let mut c = good.clone();
        c[32..36].copy_from_slice(&(MAX_PAYLOAD as u32 + 1).to_le_bytes());
        assert_eq!(look(&c), Step::Bad);
        assert_eq!(look(b"OA"), Step::NeedMore);
        assert_eq!(look(b"OB"), Step::Bad);
    }

    // Derivation: a payload with the wrong record length, a count that does not fit, or magic
    // other than ADS1 to ADS3 is refused whole and yields no report; a record with a latitude of
    // 100 degrees or a reserved flag bit is dropped alone.
    // REQ: OA-DIS-002
    #[test]
    fn payload_refusals_are_counted() {
        let mut counts = ReadCounts::default();
        let mut out = Vec::new();
        let mut p = encode_payload(&[rep(1, 0), rep(2, 0)]);
        p[8] = 3; // count 3, but two records
        decode_payload(&p, &mut counts, &mut out);
        assert_eq!((counts.payloads_refused, out.len()), (1, 0));
        decode_payload(b"XXXXXXXXXXXXXXXXXXXX", &mut counts, &mut out);
        assert_eq!(counts.payloads_not_ads, 1);
        let mut bad_lat = rep(3, 0);
        bad_lat.lat_e7 = 1_000_000_000;
        let mut bad_flags = rep(4, 0);
        bad_flags.stale = false;
        let mut p = encode_payload(&[bad_lat, bad_flags, rep(5, 0)]);
        p[16 + 80 + 38] = 0x20; // reserved flag bit in record two
        decode_payload(&p, &mut counts, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].addr, 5);
        assert_eq!((counts.records, counts.records_dropped), (3, 2));
    }

    // Derivation: absent markers (i32 minimum, 65535, 255) read as absent; a track of 3600 or more
    // is read as absent.
    // REQ: OA-DIS-002
    #[test]
    fn absent_values_are_none() {
        let mut r = rep(9, 5);
        r.baro_ft = None;
        r.gs_tenth_kt = None;
        r.track_tenth = None;
        r.nac_p = None;
        let mut counts = ReadCounts::default();
        let mut out = Vec::new();
        decode_payload(&encode_payload(&[r.clone()]), &mut counts, &mut out);
        assert_eq!(out, vec![r]);
        let mut p = encode_payload(&[rep(9, 5)]);
        p[16 + 34..16 + 36].copy_from_slice(&3600u16.to_le_bytes());
        out.clear();
        decode_payload(&p, &mut counts, &mut out);
        assert_eq!(out[0].track_tenth, None);
    }
}
