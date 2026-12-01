//! Reading a whole OAF1 stream through one [`FrameReader`]. Shell (B7): owns the buffers and the
//! reads; the framing is [`crate::reader`]'s.
//!
//! The one loop the loaders of recorded ADS-B clips share, so that none of them can forget the
//! end of the stream: a frame cut short at the end (a recording that stopped mid-write, a copy
//! that did not finish) is reported by [`FrameReader::finish`] and counted here with the other
//! damaged frames, never dropped silently.

use std::io::{self, Read, Write};

use crate::frame::{Frame, MAX_FRAME_LEN};
use crate::reader::{FrameReader, FrameWorkBudget};

/// Bytes read from the source at once.
const CHUNK_LEN: usize = 1 << 20;

/// Reads `src` to its end and calls `f` for every well-formed frame, in stream order. Returns the
/// number of damaged frames: every frame the reader refused (bad magic, kind, length or CRC) plus
/// one for a partial frame left at the end of the stream. The buffers are allocated here, once.
pub fn read_frames<R: Read>(src: &mut R, f: &mut dyn FnMut(&Frame<'_>)) -> io::Result<u64> {
    let mut buf = vec![0u8; MAX_FRAME_LEN];
    let mut rd = FrameReader::new(&mut buf).map_err(|e| io::Error::other(format!("{e:?}")))?;
    let mut bad = 0u64;
    let mut chunk = vec![0u8; CHUNK_LEN];
    loop {
        let n = match src.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        let mut at = 0usize;
        while at < n {
            let Some(rest) = chunk.get(at..n) else { break };
            let took = rd
                .push_with_budget(rest, FrameWorkBudget::for_capacity(MAX_FRAME_LEN))
                .map_err(|e| io::Error::other(format!("frame reader work refused: {e:?}")))?;
            at += took;
            loop {
                let Some(fr) = rd
                    .next_with_budget(FrameWorkBudget::for_capacity(MAX_FRAME_LEN))
                    .map_err(|e| io::Error::other(format!("frame reader work refused: {e:?}")))?
                else {
                    break;
                };
                match fr {
                    Ok(fr) => f(&fr),
                    Err(_) => bad += 1,
                }
            }
            if took == 0 {
                break;
            }
        }
    }
    if rd.finish().is_some() {
        bad += 1;
    }
    Ok(bad)
}

/// What [`frames_in_window`] read and copied.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WindowCounts {
    /// Well-formed frames read.
    pub read: u64,
    /// Frames copied: those received in the window.
    pub kept: u64,
    /// Bytes written to the output.
    pub bytes: u64,
}

/// Copies, byte for byte, every frame of `src` received in the half-open window
/// `from_ns <= recv_unix_ns < to_ns` (Unix ns) to `out`, in stream order, and counts what it
/// read and kept. An empty window (`from_ns == to_ns`) copies nothing; an inverted one
/// (`from_ns > to_ns`) is refused before anything is read. A damaged frame anywhere in `src`,
/// or one cut short at its end, is refused with `InvalidData` after the stream is read, so a cut
/// that is not whole is never reported as good; what was already written stays with the caller
/// to discard.
pub fn frames_in_window<R: Read, W: Write>(
    src: &mut R,
    out: &mut W,
    from_ns: i64,
    to_ns: i64,
) -> io::Result<WindowCounts> {
    if from_ns > to_ns {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the window is inverted: from is after to",
        ));
    }
    let mut counts = WindowCounts::default();
    let mut write_err: Option<io::Error> = None;
    let damaged = read_frames(src, &mut |fr| {
        counts.read += 1;
        if write_err.is_some() || fr.recv_unix_ns < from_ns || fr.recv_unix_ns >= to_ns {
            return;
        }
        match out.write_all(fr.raw) {
            Ok(()) => {
                counts.kept += 1;
                counts.bytes += u64::try_from(fr.raw.len()).unwrap_or(u64::MAX);
            }
            Err(e) => write_err = Some(e),
        }
    })?;
    if let Some(e) = write_err {
        return Err(e);
    }
    if damaged > 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{damaged} damaged frame(s) in the input"),
        ));
    }
    Ok(counts)
}

/// Whether the half-open spans `[from_ns, to_ns)` and `[other_from_ns, other_to_ns)` share an
/// instant. Used to refuse a cut that reaches into a sealed window.
pub fn windows_overlap(from_ns: i64, to_ns: i64, other_from_ns: i64, other_to_ns: i64) -> bool {
    from_ns < other_to_ns && other_from_ns < to_ns
}
