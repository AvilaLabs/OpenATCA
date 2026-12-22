//! The non-allocating CAT048 walk (`visit_cat048_block`) against the allocating decoder
//! (`decode_block_at`) as the oracle: the same fields for every accepted block and the same
//! error for every refused one, on every committed fuzz seed and on 12 000 generated blocks,
//! valid and corrupted.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use oa_asterix::cat048::*;
use oa_asterix::{
    decode_block_at, encode_block, visit_cat048_block, AsterixError, Block, BlockSummary, Mode3a,
    SourceId,
};

fn view_of(r: &Cat048) -> Cat048View {
    Cat048View {
        source: r.source,
        time_of_day: r.time_of_day,
        typ: r.descriptor.as_ref().map(|d| d.typ),
        polar: r.polar,
        mode3a: r.mode3a,
        flight_level: r.flight_level,
        address: r.address,
    }
}

type Outcome = Result<(Vec<Cat048View>, BlockSummary), AsterixError>;

fn oracle(buf: &[u8], base: usize) -> Outcome {
    let (b, len) = decode_block_at(buf, base)?;
    Ok(match b {
        Block::Cat048(v) => {
            let n = v.len();
            (
                v.iter().map(view_of).collect(),
                BlockSummary::Cat048 { len, records: n },
            )
        }
        Block::Cat019(v) => (
            Vec::new(),
            BlockSummary::Other {
                cat: 19,
                len,
                records: v.len(),
            },
        ),
        Block::Cat020(v) => (
            Vec::new(),
            BlockSummary::Other {
                cat: 20,
                len,
                records: v.len(),
            },
        ),
        Block::Cat021(v) => (
            Vec::new(),
            BlockSummary::Other {
                cat: 21,
                len,
                records: v.len(),
            },
        ),
        Block::Cat034(v) => (
            Vec::new(),
            BlockSummary::Other {
                cat: 34,
                len,
                records: v.len(),
            },
        ),
        Block::Cat062(v) => (
            Vec::new(),
            BlockSummary::Other {
                cat: 62,
                len,
                records: v.len(),
            },
        ),
    })
}

fn walked(buf: &[u8], base: usize) -> Outcome {
    let mut v = Vec::new();
    let s = visit_cat048_block(buf, base, |r| v.push(*r))?;
    Ok((v, s))
}

/// Same answer from both; returns whether the block was accepted. A block of another category is
/// the one documented difference: the walk checks its framing only, so only its framing refusals match.
fn same(buf: &[u8], base: usize) -> bool {
    let (o, w) = (oracle(buf, base), walked(buf, base));
    match (&o, &w) {
        (Ok(a), Ok(b)) => {
            assert_eq!(a, b, "{buf:02X?}");
            true
        }
        (Err(a), Err(b)) => {
            assert_eq!(a, b, "{buf:02X?}");
            false
        }
        // Another category whose items do not type: not a CAT048 refusal.
        (Err(a), Ok((v, BlockSummary::Other { .. }))) => {
            assert!(v.is_empty() && a.cat != 48, "{buf:02X?}: {a:?}");
            false
        }
        _ => panic!("{buf:02X?}: oracle {o:?}, walk {w:?}"),
    }
}

/// Every block of a buffer, as the stream decoder walks them.
fn same_stream(buf: &[u8]) -> (usize, usize) {
    let (mut ok, mut bad) = (0, 0);
    let mut pos = 0;
    while pos < buf.len() {
        let rest = &buf[pos..];
        let step = match oracle(rest, pos) {
            Ok((_, s)) => match s {
                BlockSummary::Cat048 { len, .. } | BlockSummary::Other { len, .. } => len,
            },
            Err(_) => 0,
        };
        if same(rest, pos) {
            ok += 1;
        } else {
            bad += 1;
        }
        if step == 0 {
            break;
        }
        pos += step;
    }
    (ok, bad)
}

fn seeds(dir: &str, skip: usize) -> Vec<Vec<u8>> {
    let d = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fuzz/seeds")
        .join(dir);
    let mut v: Vec<_> = std::fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "bin"))
        .collect();
    v.sort();
    v.iter()
        .map(|p| std::fs::read(p).unwrap()[skip..].to_vec())
        .collect()
}

// REQ: OA-AST-009
#[test]
fn the_walk_matches_the_decoder_on_every_committed_seed() {
    let (mut ok, mut bad) = (0, 0);
    for s in seeds("asterix", 0)
        .iter()
        .chain(seeds("radar-cat048", 4).iter())
    {
        let (o, b) = same_stream(s);
        ok += o;
        bad += b;
    }
    assert!(ok >= 30 && bad >= 20, "{ok} {bad}");
}

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn coin(&mut self) -> bool {
        self.next() & 1 == 1
    }
}

fn random_record(r: &mut Rng) -> Cat048 {
    let mut c = Cat048 {
        source: SourceId {
            sac: r.below(256) as u8,
            sic: r.below(256) as u8,
        },
        ..Cat048::default()
    };
    if r.coin() {
        c.time_of_day = Some(r.below(1 << 24) as u32);
    }
    if r.coin() {
        c.descriptor = Some(Trd048 {
            typ: r.below(8) as u8,
            simulated: r.coin(),
            rdp_chain2: r.coin(),
            spi: r.coin(),
            field_monitor: r.coin(),
            ext: if r.coin() { vec![0x00] } else { Vec::new() },
        });
    }
    if r.coin() {
        c.polar = Some(Polar {
            rho: r.below(65_536) as u16,
            theta: r.below(65_536) as u16,
        });
    }
    if r.coin() {
        c.mode3a = Some(Mode3a {
            not_validated: r.coin(),
            garbled: r.coin(),
            l_or_change: r.coin(),
            code: r.below(4096) as u16,
        });
    }
    if r.coin() {
        c.flight_level = Some(FlightLevel048 {
            not_validated: r.coin(),
            garbled: r.coin(),
            raw: r.below(16_384) as i16 - 8192,
        });
    }
    if r.coin() {
        c.plot = Some(PlotCharacteristics {
            ssr_runlength: r.coin().then(|| r.below(256) as u8),
            ssr_replies: r.coin().then(|| r.below(256) as u8),
            ssr_amplitude: r.coin().then(|| r.below(256) as u8 as i8),
            psr_runlength: None,
            psr_amplitude: r.coin().then(|| r.below(256) as u8 as i8),
            range_diff: Some(r.below(256) as u8 as i8),
            azimuth_diff: r.coin().then(|| r.below(256) as u8 as i8),
        });
    }
    if r.coin() {
        c.address = Some(r.below(1 << 24) as u32);
    }
    if r.coin() {
        let cs = b"ABCXYZ0189 ";
        let mut id = [b' '; 8];
        for x in &mut id {
            *x = cs[r.below(cs.len() as u64) as usize];
        }
        c.ident = Some(id);
    }
    if r.coin() {
        c.mb_data = Some(
            (0..1 + r.below(3))
                .map(|_| MbRegister {
                    data: [r.below(256) as u8; 7],
                    bds: r.below(256) as u8,
                })
                .collect(),
        );
    }
    if r.coin() {
        c.track_number = Some(r.below(4096) as u16);
    }
    if r.coin() {
        c.cartesian = Some(Cartesian {
            x: r.below(65_536) as u16 as i16,
            y: r.below(65_536) as u16 as i16,
        });
    }
    if r.coin() {
        c.track_status = Some(TrackStatus048 {
            tentative: r.coin(),
            rad: r.below(4) as u8,
            doubtful: r.coin(),
            manoeuvre: r.coin(),
            cdm: r.below(4) as u8,
            ext: Vec::new(),
        });
    }
    c
}

// REQ: OA-AST-009
#[test]
fn the_walk_matches_the_decoder_on_generated_valid_and_corrupted_blocks() {
    let mut r = Rng(0x0A57_E21C_0048_2026);
    let (mut accepted, mut refused, mut valid) = (0usize, 0usize, 0usize);
    for _ in 0..3000 {
        let recs: Vec<Cat048> = (0..1 + r.below(4)).map(|_| random_record(&mut r)).collect();
        let Ok(bytes) = encode_block(&Block::Cat048(recs)) else {
            continue;
        };
        valid += 1;
        let mut cases = vec![bytes.clone()];
        // One to three flipped bytes.
        for _ in 0..2 {
            let mut m = bytes.clone();
            for _ in 0..1 + r.below(3) {
                let i = r.below(m.len() as u64) as usize;
                m[i] ^= 1 << r.below(8);
            }
            cases.push(m);
        }
        // Truncated (with LEN as it was, and fixed up to the new length).
        let cut = r.below(bytes.len() as u64) as usize;
        cases.push(bytes[..cut].to_vec());
        let mut fixed = bytes[..cut.max(3)].to_vec();
        let n = fixed.len() as u16;
        fixed[1..3].copy_from_slice(&n.to_be_bytes());
        cases.push(fixed);
        // A random byte replaced, LEN kept.
        let mut m = bytes.clone();
        let i = r.below(m.len() as u64) as usize;
        m[i] = r.below(256) as u8;
        cases.push(m);
        for c in &cases {
            if same(c, 7) {
                accepted += 1;
            } else {
                refused += 1;
            }
        }
    }
    assert!(valid >= 2800, "{valid}");
    assert!(accepted >= 6000 && refused >= 3000, "{accepted} {refused}");
}

// REQ: OA-AST-009
#[test]
fn the_walk_reports_a_late_framing_refusal_before_an_early_typing_refusal() {
    // Record 0 carries an identification with an invalid character (a typing refusal), record 1
    // is cut short (a framing refusal). The decoder frames the whole block first.
    let mut b = vec![48u8, 0, 0];
    // FSPEC octet 1: FRN 1 (0x80) and FX; octet 2: FRN 9 (0x40).
    b.extend_from_slice(&[0x81, 0x40, 7, 9, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    // Record 1: FRN 1 and FRN 2, but the time item is cut off.
    b.extend_from_slice(&[0xC0, 7, 9, 0x00]);
    let n = b.len() as u16;
    b[1..3].copy_from_slice(&n.to_be_bytes());
    same(&b, 0);
    assert!(walked(&b, 0).is_err() && oracle(&b, 0).is_err());
    // Without the framing refusal the typing one is what both report.
    let mut c = b[..b.len() - 4].to_vec();
    let n = c.len() as u16;
    c[1..3].copy_from_slice(&n.to_be_bytes());
    same(&c, 0);
    assert!(walked(&c, 0).is_err());
}

// REQ: OA-AST-009
#[test]
fn the_walk_hands_out_each_field_and_counts_other_categories() {
    let rec = Cat048 {
        source: SourceId { sac: 7, sic: 9 },
        time_of_day: Some(5),
        polar: Some(Polar {
            rho: 2560,
            theta: 49152,
        }),
        mode3a: Some(Mode3a {
            not_validated: false,
            garbled: true,
            l_or_change: true,
            code: 0o1234,
        }),
        flight_level: Some(FlightLevel048 {
            not_validated: true,
            garbled: false,
            raw: -80,
        }),
        address: Some(0xABCDEF),
        ..Cat048::default()
    };
    let bytes = encode_block(&Block::Cat048(vec![rec.clone(), rec.clone()])).unwrap();
    let (v, s) = walked(&bytes, 0).unwrap();
    assert_eq!(v, vec![view_of(&rec); 2]);
    assert_eq!(
        s,
        BlockSummary::Cat048 {
            len: bytes.len(),
            records: 2
        }
    );
    let c21 = encode_block(&Block::Cat021(vec![
        oa_asterix::cat021::Cat021::default();
        3
    ]))
    .unwrap();
    let (v, s) = walked(&c21, 0).unwrap();
    assert!(v.is_empty());
    assert_eq!(
        s,
        BlockSummary::Other {
            cat: 21,
            len: c21.len(),
            records: 3
        }
    );
    // A CAT020 record whose latitude is past the pole: the decoder refuses the item, the walk frames it.
    let c20 = [20, 0, 14, 0x90, 7, 9, 0x7F, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0];
    let refused = decode_block_at(&c20, 0).unwrap_err();
    assert_eq!((refused.cat, refused.item), (20, 41));
    assert!(!same(&c20, 0));
    assert!(matches!(
        walked(&c20, 0),
        Ok((_, BlockSummary::Other { cat: 20, .. }))
    ));
    // A category the decoder does not know is refused as the decoder refuses it.
    assert!(!same(&[99, 0, 4, 0x80], 0));
}

// REQ: OA-AST-115
#[test]
fn the_walk_hands_out_the_type_of_i048_020_and_none_for_a_record_without_it() {
    for typ in 0..8u8 {
        for ext in [vec![], vec![0x40]] {
            let rec = Cat048 {
                source: SourceId { sac: 7, sic: 9 },
                time_of_day: Some(5),
                descriptor: Some(Trd048 {
                    typ,
                    simulated: typ % 2 == 0,
                    spi: typ % 3 == 0,
                    ext,
                    ..Trd048::default()
                }),
                polar: Some(Polar {
                    rho: 2560,
                    theta: 0,
                }),
                ..Cat048::default()
            };
            let bytes = encode_block(&Block::Cat048(vec![rec.clone()])).unwrap();
            let (v, _) = walked(&bytes, 0).unwrap();
            assert_eq!(v.len(), 1);
            assert_eq!(v[0].typ, Some(typ), "typ {typ}");
            assert!(same(&bytes, 0));
        }
    }
    let rec = Cat048 {
        source: SourceId { sac: 7, sic: 9 },
        polar: Some(Polar { rho: 1, theta: 0 }),
        ..Cat048::default()
    };
    let bytes = encode_block(&Block::Cat048(vec![rec])).unwrap();
    assert_eq!(walked(&bytes, 0).unwrap().0[0].typ, None);
}
