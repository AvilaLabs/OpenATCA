//! The position check as bytes (OA-REG-158): the verdict table, the newest report of each
//! aircraft with what the radars said of it, the radars' registration and clocks, the suspects, the
//! grid and the counts.

use super::*;
use crate::state_column::{column_decode, column_encode, option_decode, option_encode};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

impl AdsbCheck {
    pub(crate) fn state_encode(&self, enc: &mut Enc) {
        let AdsbCheck {
            // The fusion's, of the site table.
            sites: _,
            table,
            held,
            bias,
            clocks,
            clocks_since_ns,
            alike,
            // `ahead_alike` clears it before it fills it.
            ahead: _,
            // Made again from `held` by the frame's first plot that needs it: `feed` ends with
            // `by_lat_made` false.
            by_lat: _,
            by_lat_made: _,
            flagged,
            grid,
            counts,
            now_ns,
        } = self;
        table_encode(table, enc);
        column_encode(enc, held, held_encode);
        for bias in bias {
            option_encode(enc, *bias, |enc, bias| {
                #[rustfmt::skip]
                let SiteBias {
                    range_m, az_deg, range_sigma_m, az_sigma_deg,
                } = bias;
                for value in [range_m, az_deg, range_sigma_m, az_sigma_deg] {
                    enc.f64(value);
                }
            });
        }
        for clock in clocks {
            clock_encode(clock, enc);
        }
        option_encode(enc, *clocks_since_ns, Enc::i64);
        option_encode(enc, *alike, |enc, (ahead, radars)| {
            enc.f64(ahead);
            enc.usize(radars);
        });
        column_encode(enc, flagged, Enc::u32);
        grid.state_encode(enc);
        counts_encode(counts, enc);
        enc.i64(*now_ns);
    }

    pub(crate) fn state_decode(&mut self, dec: &mut Dec<'_>) -> Result<(), CodecError> {
        table_decode(&mut self.table, dec)?;
        column_decode(
            dec,
            &mut self.held,
            0..=TABLE_SIZE,
            "check.held",
            held_decode,
        )?;
        for bias in &mut self.bias {
            *bias = option_decode(dec, |dec| {
                Ok(SiteBias {
                    range_m: dec.f64()?,
                    az_deg: dec.f64()?,
                    range_sigma_m: dec.f64()?,
                    az_sigma_deg: dec.f64()?,
                })
            })?;
        }
        for clock in &mut self.clocks {
            *clock = clock_decode(dec)?;
        }
        self.clocks_since_ns = option_decode(dec, Dec::i64)?;
        self.alike = option_decode(dec, |dec| Ok((dec.f64()?, dec.usize()?)))?;
        let room = 0..=TABLE_SIZE;
        column_decode(dec, &mut self.flagged, room, "check.flagged", Dec::u32)?;
        self.grid.state_decode(dec)?;
        self.counts = counts_decode(dec)?;
        self.now_ns = dec.i64()?;
        self.by_lat_made = false;
        Ok(())
    }
}

fn table_encode(table: &CheckTable<TABLE_SIZE>, enc: &mut Enc) {
    let RefusalCounts {
        accepted,
        dropped_suspects,
        refused,
    } = *table.counts();
    enc.u32(accepted);
    enc.u32(dropped_suspects);
    refused.iter().for_each(|n| enc.u32(*n));
    enc.usize(table.len());
    for (address, last_ns, bits, held) in table.rows() {
        enc.u32(address);
        enc.u64(last_ns);
        enc.u16(bits);
        enc.u8(held);
    }
}

fn table_decode(table: &mut CheckTable<TABLE_SIZE>, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    table.restart(RefusalCounts {
        accepted: dec.u32()?,
        dropped_suspects: dec.u32()?,
        refused: dec.u32s()?,
    });
    for _ in 0..dec.len(TABLE_SIZE, "check.table")? {
        let row = (dec.u32()?, dec.u64()?, dec.u16()?, dec.u8()?);
        refuse_unless(table.restore_row(row), "check.table")?;
    }
    Ok(())
}

fn held_encode(enc: &mut Enc, held: Held) {
    #[rustfmt::skip]
    let Held {
        report, lat_e7, lon_e7, used, low_quality, seen, any_result, two_radars,
    } = held;
    #[rustfmt::skip]
    let Report {
        address, time_ns, latitude_deg, longitude_deg, altitude_ft, velocity, radius_95_m,
    } = report;
    enc.u32(address);
    enc.u64(time_ns);
    enc.f64(latitude_deg);
    enc.f64(longitude_deg);
    option_encode(enc, altitude_ft, Enc::f64);
    option_encode(enc, velocity, |enc, v| {
        enc.f64(v.east_mps);
        enc.f64(v.north_mps);
    });
    option_encode(enc, radius_95_m, Enc::f64);
    enc.i32(lat_e7);
    enc.i32(lon_e7);
    for flag in [used, low_quality, any_result, two_radars] {
        enc.bool(flag);
    }
    for Seen {
        radar,
        time_ns,
        outside,
        east,
        north,
        cov,
    } in seen
    {
        enc.u16(radar);
        enc.u64(time_ns);
        enc.bool(outside);
        for value in [east, north].into_iter().chain(cov) {
            enc.f64(value);
        }
    }
}

fn held_decode(dec: &mut Dec<'_>) -> Result<Held, CodecError> {
    let report = Report {
        address: dec.u32()?,
        time_ns: dec.u64()?,
        latitude_deg: dec.f64()?,
        longitude_deg: dec.f64()?,
        altitude_ft: option_decode(dec, Dec::f64)?,
        velocity: option_decode(dec, |dec| {
            Ok(Velocity {
                east_mps: dec.f64()?,
                north_mps: dec.f64()?,
            })
        })?,
        radius_95_m: option_decode(dec, Dec::f64)?,
    };
    let (lat_e7, lon_e7) = (dec.i32()?, dec.i32()?);
    let [used, low_quality, any_result, two_radars] = dec.bools()?;
    let mut seen = [NO_SEEN; SEEN];
    for slot in &mut seen {
        *slot = Seen {
            radar: dec.u16()?,
            time_ns: dec.u64()?,
            outside: dec.bool()?,
            east: dec.f64()?,
            north: dec.f64()?,
            cov: dec.f64s()?,
        };
    }
    #[rustfmt::skip]
    let held = Held { report, lat_e7, lon_e7, used, low_quality, seen, any_result, two_radars };
    Ok(held)
}

pub(crate) fn clock_says_encode(enc: &mut Enc, says: ClockSays) {
    enc.u8(match says {
        ClockSays::CannotTell => 0,
        ClockSays::Right => 1,
        ClockSays::Slow => 2,
    });
}

pub(crate) fn clock_says_decode(dec: &mut Dec<'_>) -> Result<ClockSays, CodecError> {
    match dec.u8()? {
        0 => Ok(ClockSays::CannotTell),
        1 => Ok(ClockSays::Right),
        2 => Ok(ClockSays::Slow),
        tag => Err(CodecError::UnknownTag("clock answer", tag)),
    }
}

fn clock_encode(clock: &Clock, enc: &mut Enc) {
    #[rustfmt::skip]
    let Clock {
        spans, held, since_right, says, ahead_s,
    } = clock;
    for ClockFit {
        n,
        rate,
        diff,
        products,
    } in spans
    {
        enc.u32(*n);
        for value in rate.iter().chain(diff).chain(products) {
            enc.f64(*value);
        }
    }
    enc.usize(*held);
    enc.usize(*since_right);
    clock_says_encode(enc, *says);
    enc.f64(*ahead_s);
}

fn clock_decode(dec: &mut Dec<'_>) -> Result<Clock, CodecError> {
    let mut clock = Clock::default();
    for span in &mut clock.spans {
        *span = ClockFit {
            n: dec.u32()?,
            rate: dec.f64s()?,
            diff: dec.f64s()?,
            products: dec.f64s()?,
        };
    }
    clock.held = dec.usize()?;
    refuse_unless(clock.held <= CLOCK_MAX_SPANS, "check.clock_spans")?;
    clock.since_right = dec.usize()?;
    clock.says = clock_says_decode(dec)?;
    clock.ahead_s = dec.f64()?;
    Ok(clock)
}

/// [`CheckCounts`] in the order named: taken apart with no `..` and made again.
macro_rules! counts_bytes {
    ($($f:ident),* $(,)?) => {
        fn counts_encode(counts: &CheckCounts, enc: &mut Enc) {
            let CheckCounts { $($f),* } = counts;
            $(enc.u64(*$f);)*
        }

        fn counts_decode(dec: &mut Dec<'_>) -> Result<CheckCounts, CodecError> {
            Ok(CheckCounts { $($f: dec.u64()?),* })
        }
    };
}
counts_bytes! {
    plots_seen, checked, checked_outside, confirmed_by_radars, confirmed_by_registration,
    unconfirmed_single_radar, radars_inconsistent, aircraft_with_results,
    aircraft_with_two_radars, no_report_in_window, refused, not_comparable, reports_seen,
    reports_compared, reports_no_plot_in_window, reports_not_held, reports_held, events_lost,
    suspects_begun, integrity_drops,
}
