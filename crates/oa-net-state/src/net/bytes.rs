//! The state table as bytes: each net's last report and what it holds standing. The staleness
//! limit and the future horizon are the configuration's and are not written.

use oa_field_codec::{CodecError, Dec, Enc};

use super::*;

/// Appends the state table.
pub fn state_table_encode(t: &StateTable, enc: &mut Enc) {
    let StateTable {
        slots,
        // The configuration's, this and the next.
        stale_limit_ns: _,
        future_horizon_ns: _,
        latched,
        rejected,
        future_rejected,
        backdated_applied,
    } = t;
    for slot in slots {
        let Slot {
            report,
            at_ns,
            reported,
            bad_time,
        } = slot;
        report_encode(*report, enc);
        enc.i64(*at_ns);
        enc.bool(*reported);
        enc.bool(*bad_time);
    }
    for count in latched.iter().flatten() {
        enc.u32(*count);
    }
    enc.u32(*rejected);
    enc.u32(*future_rejected);
    enc.u32(*backdated_applied);
}

/// Reads what [`state_table_encode`] wrote into a table made with the configuration's limits.
pub fn state_table_decode(t: &mut StateTable, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    for slot in &mut t.slots {
        *slot = Slot {
            report: report_decode(dec)?,
            at_ns: dec.i64()?,
            reported: dec.bool()?,
            bad_time: dec.bool()?,
        };
    }
    for row in &mut t.latched {
        *row = dec.u32s()?;
    }
    t.rejected = dec.u32()?;
    t.future_rejected = dec.u32()?;
    t.backdated_applied = dec.u32()?;
    Ok(())
}

fn report_encode(report: NetReport, enc: &mut Enc) {
    match report {
        NetReport::Running => enc.u8(0),
        NetReport::Degraded {
            reason,
            area,
            count,
        } => {
            enc.u8(1);
            enc.u8(reason as u8);
            match area {
                Area::Whole => enc.u8(0),
                Area::Polygon(id) => {
                    enc.u8(1);
                    enc.u32(id);
                }
            }
            enc.u32(count);
        }
        NetReport::Unavailable { reason } => {
            enc.u8(2);
            enc.u8(reason as u8);
        }
    }
}

fn reason_decode(dec: &mut Dec<'_>) -> Result<Reason, CodecError> {
    let code = dec.u8()?;
    REASONS
        .iter()
        .copied()
        .find(|&r| r as u8 == code)
        .ok_or(CodecError::UnknownTag("states.reason", code))
}

fn report_decode(dec: &mut Dec<'_>) -> Result<NetReport, CodecError> {
    Ok(match dec.u8()? {
        0 => NetReport::Running,
        1 => NetReport::Degraded {
            reason: reason_decode(dec)?,
            area: match dec.u8()? {
                0 => Area::Whole,
                1 => Area::Polygon(dec.u32()?),
                tag => return Err(CodecError::UnknownTag("states.area", tag)),
            },
            count: dec.u32()?,
        },
        2 => NetReport::Unavailable {
            reason: reason_decode(dec)?,
        },
        tag => return Err(CodecError::UnknownTag("states.report", tag)),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    fn table() -> StateTable {
        state_table_new(10_000_000_000, 1_000_000_000).unwrap()
    }

    fn bytes(t: &StateTable) -> Vec<u8> {
        let mut enc = Enc::new();
        state_table_encode(t, &mut enc);
        enc.bytes
    }

    /// A table with a report of each kind, a latched reason and each refusal counted.
    fn busy() -> StateTable {
        let mut t = table();
        let degraded = NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            area: Area::Polygon(7),
            count: 3,
        };
        let lost = NetReport::Unavailable {
            reason: Reason::SurveillanceLost,
        };
        state_report(&mut t, NetId::ConflictAlert, degraded, 5, 5).unwrap();
        state_report(&mut t, NetId::Msaw, lost, 6, 6).unwrap();
        state_report(&mut t, NetId::AreaProximity, NetReport::Running, 9, 9).unwrap();
        state_report(&mut t, NetId::Msaw, degraded, 4, 6).unwrap_err();
        state_report(&mut t, NetId::AreaProximity, lost, 8, 9).unwrap();
        state_report(&mut t, NetId::ApproachPath, lost, 3_000_000_000, 9).unwrap_err();
        let whole = NetReport::Degraded {
            reason: Reason::BudgetExceeded,
            area: Area::Whole,
            count: 1,
        };
        state_report(&mut t, NetId::ApproachPath, whole, 9, 9).unwrap();
        state_latch(&mut t, NetId::Msaw, Reason::TerrainNotLoaded, 2);
        t
    }

    // REQ: OA-REG-153
    #[test]
    fn a_state_table_read_back_writes_the_same_bytes_and_reports_the_same() {
        let original = busy();
        let written = bytes(&original);
        let mut back = table();
        let mut dec = Dec::new(&written);
        state_table_decode(&mut back, &mut dec).unwrap();
        dec.finish().unwrap();
        assert_eq!(bytes(&back), written);

        let mut live = original.clone();
        for t in 10..70 {
            for table in [&mut live, &mut back] {
                let report = if t % 7 < 3 {
                    NetReport::Running
                } else {
                    NetReport::Unavailable {
                        reason: Reason::Maintenance,
                    }
                };
                let net = NETS[t as usize % NET_COUNT];
                let dated = if t % 5 == 0 { t - 8 } else { t };
                let _ = state_report(table, net, report, dated, t);
            }
            for net in NETS {
                let inhibits = crate::inhibit::inhibits_new();
                assert_eq!(
                    net_status(&live, &inhibits, net, t),
                    net_status(&back, &inhibits, net, t)
                );
            }
        }
        assert_eq!(bytes(&back), bytes(&live));
    }

    // REQ: OA-REG-153
    #[test]
    fn bad_state_table_bytes_are_refused_by_name() {
        // A table that never reported starts with slot 0: tag, time, two flags.
        let fine = bytes(&table());
        let refused = |at: usize, value: u8| {
            let mut bad = fine.clone();
            bad[at] = value;
            state_table_decode(&mut table(), &mut Dec::new(&bad))
        };
        assert_eq!(
            refused(0, 9),
            Err(CodecError::UnknownTag("states.report", 9))
        );
        assert_eq!(
            refused(0, 2),
            Err(CodecError::UnknownTag("states.reason", 0))
        );
        let mut degraded = fine.clone();
        degraded.splice(0..1, [1, 1, 9]);
        assert_eq!(
            state_table_decode(&mut table(), &mut Dec::new(&degraded)),
            Err(CodecError::UnknownTag("states.area", 9))
        );
        assert_eq!(refused(9, 2), Err(CodecError::UnknownTag("bool", 2)));
        let short = &fine[..fine.len() - 1];
        assert_eq!(
            state_table_decode(&mut table(), &mut Dec::new(short)),
            Err(CodecError::Truncated)
        );
    }
}
