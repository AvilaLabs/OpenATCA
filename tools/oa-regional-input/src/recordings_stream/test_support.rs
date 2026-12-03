use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT: AtomicU64 = AtomicU64::new(1);

pub fn temporary_path(label: &str) -> Result<PathBuf, Box<dyn Error>> {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    Ok(std::env::temp_dir().join(format!(
        "oa_h2_oaf_{label}_{}_{}.oaf",
        std::process::id(),
        id
    )))
}

pub fn encoded_frame(
    kind: u8,
    flags: u8,
    sequence: u64,
    time_ns: i64,
    payload: &[u8],
) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut bytes = vec![0; oa_feed::HEADER_LEN + payload.len() + oa_feed::TRAILER_LEN];
    let size = oa_feed::encode_frame(
        &mut bytes,
        kind,
        flags,
        sequence,
        time_ns,
        time_ns / 1_000_000,
        payload,
    )
    .ok_or_else(|| std::io::Error::other("synthetic OAF frame encoding failed"))?;
    bytes.truncate(size);
    Ok(bytes)
}

pub fn write_payload_frame(
    path: &PathBuf,
    kind: oa_feed::Kind,
    sequence: u64,
    time_ns: i64,
    payload: &[u8],
) -> Result<(), Box<dyn Error>> {
    let bytes = encoded_frame(kind as u8, oa_feed::FLAG_BYTES, sequence, time_ns, payload)?;
    fs::write(path, bytes)?;
    Ok(())
}
