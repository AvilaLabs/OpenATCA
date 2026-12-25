//! The pool of primary paths as bytes (OA-REG-158): the free slots in their order, every held
//! path with its places in the lists, and each radar's drift samples. Core (pure).

use super::fit::Samples;
use super::lists::{Link, List};
use super::*;
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

impl PrimaryPaths {
    /// Appends what one call leaves for the next.
    pub fn encode(&self, enc: &mut Enc) {
        let PrimaryPaths {
            radars,
            slots,
            free,
            lengths,
            // The configuration's.
            plots_max: _,
            // Each cleared by `offer` or `find` before it is filled.
            spots: _,
            cands: _,
            outcomes: _,
            took: _,
            // Cleared by `Samples::drift` before it is filled.
            work: _,
            calls,
            next_id,
            counts,
        } = self;
        enc.u64(*calls);
        enc.u64(*next_id);
        counts_encode(counts, enc);
        for list in lengths {
            list_encode(list, enc);
        }
        enc.usize(radars.len());
        for radar in radars {
            let Radar {
                // The configuration's.
                period_ns: _,
                paths,
                samples: Samples { ring, next },
            } = radar;
            list_encode(paths, enc);
            enc.usize(ring.len());
            for Sample { t_ns, vel } in ring {
                enc.i64(*t_ns);
                enc.f32(vel.0);
                enc.f32(vel.1);
            }
            enc.usize(*next);
        }
        enc.usize(slots.len());
        enc.usize(free.len());
        let mut held = vec![true; slots.len()];
        for slot in free {
            enc.u32(*slot);
            if let Some(held) = held.get_mut(*slot as usize) {
                *held = false;
            }
        }
        for (path, held) in slots.iter().zip(held) {
            if held {
                path_encode(path, enc);
            }
        }
    }

    /// Reads what [`PrimaryPaths::encode`] wrote into a pool made for the same radars and room.
    pub fn decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        self.calls = dec.u64()?;
        self.next_id = dec.u64()?;
        self.counts = counts_decode(dec)?;
        let room = self.slots.len();
        for list in &mut self.lengths {
            *list = list_decode(room, dec)?;
        }
        refuse_unless(dec.usize()? == self.radars.len(), "primary.radars")?;
        for radar in &mut self.radars {
            radar.paths = list_decode(room, dec)?;
            radar.samples.ring.clear();
            for _ in 0..dec.len(DRIFT_SAMPLES_MAX, "primary.samples")? {
                radar.samples.ring.push(Sample {
                    t_ns: dec.i64()?,
                    vel: (dec.f32()?, dec.f32()?),
                });
            }
            radar.samples.next = dec.len(DRIFT_SAMPLES_MAX, "primary.samples")?;
        }
        refuse_unless(dec.usize()? == room, "primary.slots")?;
        let mut held = vec![true; room];
        self.free.clear();
        for _ in 0..dec.len(room, "primary.free")? {
            let slot = dec.u32()?;
            let flag = held.get_mut(slot as usize).filter(|flag| **flag);
            *flag.ok_or(CodecError::BadValue("primary.free"))? = false;
            self.free.push(slot);
        }
        for (path, held) in self.slots.iter_mut().zip(held) {
            *path = if held {
                path_decode(room, dec)?
            } else {
                NO_PATH
            };
        }
        Ok(())
    }
}

/// A place in a list: a slot of the pool, or none.
fn place(room: usize, dec: &mut Dec<'_>) -> Result<u32, CodecError> {
    let slot = dec.u32()?;
    refuse_unless(slot == NIL || (slot as usize) < room, "primary.link")?;
    Ok(slot)
}

fn list_encode(list: &List, enc: &mut Enc) {
    let List { head, tail } = list;
    enc.u32(*head);
    enc.u32(*tail);
}

fn list_decode(room: usize, dec: &mut Dec<'_>) -> Result<List, CodecError> {
    Ok(List {
        head: place(room, dec)?,
        tail: place(room, dec)?,
    })
}

fn counts_encode(counts: &PrimaryCounts, enc: &mut Enc) {
    let PrimaryCounts {
        offered,
        joined,
        started,
        shed_plots,
        ended,
        shed_paths,
        begun,
        held_drift,
        pairs,
        paths_peak,
    } = counts;
    for count in [
        offered, joined, started, shed_plots, ended, shed_paths, begun, held_drift, pairs,
        paths_peak,
    ] {
        enc.u64(*count);
    }
}

fn counts_decode(dec: &mut Dec<'_>) -> Result<PrimaryCounts, CodecError> {
    Ok(PrimaryCounts {
        offered: dec.u64()?,
        joined: dec.u64()?,
        started: dec.u64()?,
        shed_plots: dec.u64()?,
        ended: dec.u64()?,
        shed_paths: dec.u64()?,
        begun: dec.u64()?,
        held_drift: dec.u64()?,
        pairs: dec.u64()?,
        paths_peak: dec.u64()?,
    })
}

fn path_encode(path: &Path, enc: &mut Enc) {
    let Path {
        id,
        last_t_ns,
        dots,
        state,
        cov,
        count,
        links,
        stamp,
        radar,
        mark,
        drift_sampled,
        held_counted,
    } = path;
    enc.u64(*id);
    enc.i64(*last_t_ns);
    for Dot { t_ms, x, y } in dots {
        enc.u32(*t_ms);
        enc.f32(*x);
        enc.f32(*y);
    }
    for value in state.iter().chain(cov) {
        enc.f32(*value);
    }
    enc.u32(*count);
    for Link { prev, next } in links {
        enc.u32(*prev);
        enc.u32(*next);
    }
    enc.u64(*stamp);
    enc.u32(*radar);
    enc.u8(match mark {
        PathState::Forming => 0,
        PathState::HeldDrift => 1,
        PathState::Begun => 2,
    });
    enc.bool(*drift_sampled);
    enc.bool(*held_counted);
}

fn path_decode(room: usize, dec: &mut Dec<'_>) -> Result<Path, CodecError> {
    let mut path = NO_PATH;
    path.id = dec.u64()?;
    path.last_t_ns = dec.i64()?;
    for dot in &mut path.dots {
        *dot = Dot {
            t_ms: dec.u32()?,
            x: dec.f32()?,
            y: dec.f32()?,
        };
    }
    path.state = dec.f32s()?;
    path.cov = dec.f32s()?;
    path.count = dec.u32()?;
    for link in &mut path.links {
        *link = Link {
            prev: place(room, dec)?,
            next: place(room, dec)?,
        };
    }
    path.stamp = dec.u64()?;
    path.radar = dec.u32()?;
    path.mark = match dec.u8()? {
        0 => PathState::Forming,
        1 => PathState::HeldDrift,
        2 => PathState::Begun,
        tag => return Err(CodecError::UnknownTag("primary.mark", tag)),
    };
    path.drift_sampled = dec.bool()?;
    path.held_counted = dec.bool()?;
    Ok(path)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    const S: i64 = 1_000_000_000;
    // Each radar is offered plots every 2 s, a turn of its own.
    const PERIODS: [i64; 2] = [2 * S, 2 * S];

    /// One second: each radar in turn sees six aircraft flying east 5 km apart and a plot that
    /// is nowhere twice.
    fn step(pool: &mut PrimaryPaths, i: i64) -> (Vec<Outcome>, Vec<PathView>) {
        let radar = usize::from(i % 2 == 0);
        let plot = |north_m: f64, east_m: f64| PrimaryPlot {
            t_ns: i * S,
            range_m: oa_math::hypot(east_m, north_m),
            az_deg: oa_math::atan2(east_m, north_m)
                .to_degrees()
                .rem_euclid(360.0),
        };
        let mut plots: Vec<_> = (0..6)
            .map(|a| {
                plot(
                    20_000.0 + 5_000.0 * a as f64,
                    (80.0 + 30.0 * a as f64) * i as f64,
                )
            })
            .collect();
        plots.push(plot(-15_000.0 - 900.0 * i as f64, 700.0 * (i % 11) as f64));
        let outcomes = pool.offer(radar, &plots).to_vec();
        (outcomes, pool.paths(radar).collect())
    }

    fn made() -> PrimaryPaths {
        PrimaryPaths::new(&PERIODS, 16, 32)
    }

    fn bytes(pool: &PrimaryPaths) -> Vec<u8> {
        let mut enc = Enc::new();
        pool.encode(&mut enc);
        enc.bytes
    }

    fn read(bytes: &[u8], mut into: PrimaryPaths) -> Result<PrimaryPaths, CodecError> {
        let mut dec = Dec::new(bytes);
        into.decode(&mut dec)?;
        dec.finish()?;
        Ok(into)
    }

    // Derivation: the stray plots start a path each in a pool of 16, so paths are shed and the
    // free slots' order decides where the next goes; the aircraft's paths begin after 30 s.
    // REQ: OA-REG-158
    #[test]
    fn paths_read_back_do_what_the_written_ones_do() {
        let mut pool = made();
        for i in 0..30 {
            step(&mut pool, i);
        }
        let written = bytes(&pool);
        let mut back = read(&written, made()).unwrap();
        assert!(bytes(&back) == written);
        for i in 30..90 {
            assert_eq!(step(&mut back, i), step(&mut pool, i), "{i} s");
            assert_eq!(back.counts(), pool.counts(), "{i} s");
            assert!(bytes(&back) == bytes(&pool), "{i} s");
        }
        assert!(pool.counts().begun > 0 && pool.counts().shed_paths > 0);
        let other = read(&written, PrimaryPaths::new(&PERIODS, 8, 32));
        assert!(matches!(other, Err(CodecError::BadValue(_))));
        let other = read(&written, PrimaryPaths::new(&PERIODS[..1], 16, 32));
        assert_eq!(other.err(), Some(CodecError::BadValue("primary.radars")));
        let cut = written.len() - 1;
        let refused = read(&written[..cut], made());
        assert_eq!(refused.err(), Some(CodecError::Truncated));
    }
}
