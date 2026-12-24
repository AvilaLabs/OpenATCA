#![allow(clippy::unwrap_used, clippy::indexing_slicing)]

use super::*;
use crate::alert_control::{
    end_aircraft_inhibits, end_emergency_acks, end_pairs_without_alert, housekeeping_ended,
};
use oa_safety::inhibit::{
    emergency_ack_create, inhibits_new, pair_suppress_create, track_inhibit_create,
    AlertControlText, EmergencyAckRequest, InhibitConfig, InhibitTable, PairSuppressRequest,
    TrackCase, TrackInhibitRequest, TrackLive, NO_DURATION_LIMIT,
};
use oa_safety::net::{NetId, NET_COUNT};

const S: i64 = 1_000_000_000;

fn text() -> AlertControlText<'static> {
    AlertControlText {
        reason: "COORDINATED",
        author: "P7",
    }
}

/// Pair suppressions that run out at 105 s and 190 s and one for 500 s, three aircraft
/// inhibitions and three acknowledged emergencies, all made at 100 s.
fn controls() -> Box<InhibitTable> {
    let mut table = Box::new(inhibits_new());
    let mut max_duration_ns = [Some(3600 * S); NET_COUNT];
    max_duration_ns[NetId::Msaw as usize] = Some(NO_DURATION_LIMIT);
    let config = InhibitConfig {
        max_duration_ns,
        max_start_ahead_ns: Some(3600 * S),
        max_extent_e7: Some(20_000_000),
        max_alert_suppression_ns: Some(3600 * S),
        allow_military_group_suppression: true,
    };
    for (addr_b, end_ns) in [(22, 105 * S), (33, 190 * S), (44, 500 * S)] {
        let pair = PairSuppressRequest {
            addr_a: 11,
            addr_b,
            alert_start_ns: 90 * S,
            start_ns: 100 * S,
            end_ns,
            text: text(),
        };
        pair_suppress_create(&mut table, &config, &pair, 100 * S).unwrap();
    }
    for addr in [71, 72, 73] {
        let inhibit = TrackInhibitRequest {
            net: NetId::Msaw,
            addr,
            case: TrackCase::Vfr,
            start_ns: 100 * S,
            reason: "VFR NO ALERTS",
            author: "P7",
        };
        track_inhibit_create(&mut table, &config, &inhibit, 100 * S).unwrap();
        let ack = EmergencyAckRequest {
            addr: addr + 10,
            code: 0o7700,
            start_ns: 100 * S,
            reason: "ACK",
            author: "P7",
        };
        emergency_ack_create(&mut table, &ack, 100 * S).unwrap();
    }
    table
}

/// One cutoff: an aircraft inhibition ends when its track is gone, an acknowledgment when its
/// alert is, a pair suppression when it runs out or, from 150 s, with no alert open.
fn cutoff(table: &mut InhibitTable, ended: &mut EndedControls, second: i64) {
    let now = second * S;
    let gone = [(71, 108), (72, 130), (73, 155)];
    let live: Vec<TrackLive> = gone
        .iter()
        .filter(|(_, at)| second < *at)
        .map(|&(addr, _)| TrackLive { addr, active: true })
        .collect();
    end_aircraft_inhibits(table, ended, &live, now);
    let alerts: Vec<(u32, u16)> = gone
        .iter()
        .filter(|(_, at)| second < *at + 5)
        .map(|&(addr, _)| (addr + 10, 0o7700))
        .collect();
    end_emergency_acks(table, ended, &alerts, now);
    let lost = if second >= 150 {
        end_pairs_without_alert(table, &[], |addr| addr != 33, now)
    } else {
        Vec::new()
    };
    housekeeping_ended(table, ended, now, &lost);
    // The chain takes what is pending.
    if second % 40 == 0 {
        ended.discard_audit();
    }
}

fn bytes(ended: &EndedControls) -> Vec<u8> {
    let mut enc = Enc::new();
    ended_encode(ended, &mut enc);
    enc.bytes
}

fn read(bytes: &[u8]) -> Result<EndedControls, CodecError> {
    let mut ended = EndedControls::new();
    let mut dec = Dec::new(bytes);
    ended_decode(&mut ended, &mut dec)?;
    dec.finish()?;
    Ok(ended)
}

// Derivation: at 110 s the pair ended at 105 s, the first inhibition (108 s) and no
// acknowledgment (113 s) are held with their records pending. The 60 cutoffs after it see two
// more inhibitions, three acknowledgments and a pair end with a lost track, and the notices of
// the early ends run out.
// REQ: OA-REG-153
#[test]
fn the_ended_controls_read_back_do_in_sixty_cutoffs_what_the_written_ones_do() {
    let mut table = controls();
    let mut ended = EndedControls::new();
    for second in 101..=110 {
        cutoff(&mut table, &mut ended, second);
    }
    ended.add_lost(2);
    assert_eq!(ended.items().len(), 2);
    assert!(ended.items().iter().all(|c| c.audit.is_some()));
    let written = bytes(&ended);
    let mut back = read(&written).unwrap();
    assert!(bytes(&back) == written);
    let mut back_table = table.clone();
    let mut most = 0;
    for second in 111..=170 {
        cutoff(&mut table, &mut ended, second);
        cutoff(&mut back_table, &mut back, second);
        assert_eq!(back.items(), ended.items(), "{second} s");
        assert_eq!(back.count(second * S), ended.count(second * S));
        assert_eq!(back.audit_unwritten(), ended.audit_unwritten());
        most = most.max(ended.items().len());
    }
    assert!(most >= 4, "{most}");
    assert_eq!(ended.audit_unwritten(), 2);
    assert!(bytes(&back) == bytes(&ended));
}

// Derivation: the count is the first eight bytes; the first record then has its kind at 8, its
// id at 9, its end at 13, its audit tag at 21 and, for a pair end, the reason at 22.
// REQ: OA-REG-153
#[test]
fn bytes_that_do_not_fit_the_record_are_refused_by_field() {
    let mut table = controls();
    let mut ended = EndedControls::new();
    for second in 101..=106 {
        cutoff(&mut table, &mut ended, second);
    }
    let written = bytes(&ended);
    let with = |at: usize, byte: u8| {
        let mut bad = written.clone();
        bad[at] = byte;
        read(&bad).err()
    };
    assert_eq!(with(0, 65), Some(CodecError::BadValue("ended.items")));
    assert_eq!(with(8, 7), Some(CodecError::UnknownTag("ended.kind", 7)));
    assert_eq!(with(21, 4), Some(CodecError::UnknownTag("ended.audit", 4)));
    assert_eq!(with(22, 3), Some(CodecError::UnknownTag("ended.reason", 3)));
    let cut = written.len() - 1;
    assert_eq!(read(&written[..cut]).err(), Some(CodecError::Truncated));
}
