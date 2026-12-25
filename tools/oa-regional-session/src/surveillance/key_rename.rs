//! The change of a track's key under the session's per-key state (OA-REG-100). Shell (B1, B3).
//!
//! With radar fusion a radar-only aircraft is keyed by a radar key (`KEY_RADAR_BASE` and above) and
//! becomes the track of its address when ADS-B names it (`ADOPT_TAKEN`), or ends into the address
//! track of the same aircraft (`ADOPT_RETIRED`). Conflict alert, the terrain warning and the
//! session keep their state by key, so each frame, before the nets run, every key change the
//! fusion made since the last frame is applied to all of it: one alert goes on, from its own
//! first cycle, under the new key, where it would otherwise end and begin again as a second.
//! Every change is written to the audit record of the session ([`KeyRenames`]).

mod bytes;

use super::Surveillance;
use oa_safety::inhibit::ControlChanges;
use oa_track::fusion::AdoptRecord;
use std::collections::BTreeMap;

/// The most key changes the session record holds; one more is counted in
/// [`KeyRenames::unlogged`] and still applied.
pub(crate) const KEY_RENAME_LOG_MAX: usize = 1024;

/// The most alerts one change lists (carried, joined or ended, conflict and terrain together); one
/// more is counted in [`AlertChanges::unlisted`]. Eight is room for the pairs of an aircraft in a
/// busy sector and keeps the 1,024 records of a session near 650 KiB.
pub(crate) const KEY_RENAME_ALERTS_MAX: usize = 8;

/// [`AlertChange::kind`]: a conflict alert that named the old key names the new one.
pub const ALERT_CA_CARRIED: u8 = 1;
/// [`AlertChange::kind`]: a conflict alert of the old key joined the alert of its pair that the
/// new key had; the one that stands has the earlier of the two starts.
pub const ALERT_CA_JOINED: u8 = 2;
/// [`AlertChange::kind`]: a conflict alert between the old and the new key ended, as a close with
/// `AF_SAME_AIRCRAFT` in the alert log.
pub const ALERT_CA_ENDED: u8 = 3;
/// [`AlertChange::kind`]: the terrain alert of the old key is the new key's.
pub const ALERT_MSAW_CARRIED: u8 = 4;
/// [`AlertChange::kind`]: the terrain alert of the old key joined the one the new key had.
pub const ALERT_MSAW_JOINED: u8 = 5;

/// One alert a key change carried, joined or ended. A terrain alert has one key, listed as the
/// first of its pair with the second zero. An ended alert has no pair after (zero) and no start
/// after (`i64::MIN`). Plain data. A7.2: cold, a few per key change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AlertChange {
    /// An `ALERT_` kind; zero is an empty slot.
    pub kind: u8,
    pub addr_a_before: u32,
    pub addr_b_before: u32,
    pub addr_a_after: u32,
    pub addr_b_after: u32,
    pub start_before_ns: i64,
    pub start_after_ns: i64,
}

/// The alerts a key change touched, in the order it touched them (conflict, then terrain), bounded
/// by [`KEY_RENAME_ALERTS_MAX`]. A7.2: cold, one per key change.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AlertChanges {
    pub items: [AlertChange; KEY_RENAME_ALERTS_MAX],
    pub len: u8,
    /// Alerts past the bound: counted, not listed.
    pub unlisted: u32,
}

impl AlertChanges {
    /// The listed changes.
    pub fn listed(&self) -> &[AlertChange] {
        self.items.get(..usize::from(self.len)).unwrap_or(&[])
    }

    fn push(&mut self, change: AlertChange) {
        match self.items.get_mut(usize::from(self.len)) {
            Some(slot) => {
                *slot = change;
                self.len += 1;
            }
            None => self.unlisted = self.unlisted.saturating_add(1),
        }
    }
}

/// One key change and what it carried. Plain data. A7.2: cold, one per change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyRename {
    /// The frame it was applied before, Unix ns.
    pub frame_ns: i64,
    /// The time of the fusion's decision, Unix ns.
    pub decided_ns: i64,
    /// `ADOPT_TAKEN` or `ADOPT_RETIRED` of the fusion.
    pub kind: u8,
    /// The key the aircraft had and the key it has.
    pub old: u32,
    pub new: u32,
    /// Open conflict alerts that named the old key; the earliest of their starts (`i64::MIN`
    /// when none); those joined with an alert the new key already had; and those between the two
    /// keys, which ended.
    pub ca_alerts: u32,
    pub ca_start_ns: i64,
    pub ca_joined: u32,
    pub ca_self_pairs: u32,
    /// The same for open terrain alerts.
    pub msaw_alerts: u32,
    pub msaw_start_ns: i64,
    pub msaw_joined: u32,
    /// Pair and group suppressions that went with the key, and pair suppressions between the two
    /// keys that were ended.
    pub controls: u32,
    pub controls_removed: u32,
    /// Each alert carried, joined or ended, and each control carried, moved to a joined alert's
    /// start, joined or ended.
    pub alerts: AlertChanges,
    pub control_changes: ControlChanges,
}

/// The audit record of the key changes of a session. A7.2: cold, one per session.
#[derive(Clone, Debug, Default)]
pub(crate) struct KeyRenames {
    log: Vec<KeyRename>,
    /// Where the current frame's changes start in `log`.
    frame_from: usize,
    /// Changes applied that the record had no room for.
    unlogged: u64,
}

impl KeyRenames {
    /// A record with room for [`KEY_RENAME_LOG_MAX`] changes, allocated now.
    pub(crate) fn with_room() -> Result<Self, String> {
        let mut log = Vec::new();
        log.try_reserve_exact(KEY_RENAME_LOG_MAX)
            .map_err(|_| "key change record allocation refused")?;
        Ok(Self {
            log,
            frame_from: 0,
            unlogged: 0,
        })
    }

    /// The changes applied before the last frame.
    pub(crate) fn frame(&self) -> &[KeyRename] {
        self.log.get(self.frame_from..).unwrap_or(&[])
    }

    /// The table, for the memory report.
    pub(crate) fn table(&self) -> &Vec<KeyRename> {
        &self.log
    }

    /// Every change of the session so far.
    pub(crate) fn all(&self) -> &[KeyRename] {
        &self.log
    }

    /// Changes applied that the record had no room for.
    pub(crate) fn unlogged(&self) -> u64 {
        self.unlogged
    }

    fn begin_frame(&mut self) {
        self.frame_from = self.log.len();
    }

    fn push(&mut self, rename: KeyRename) {
        if self.log.len() < KEY_RENAME_LOG_MAX {
            self.log.push(rename);
        } else {
            self.unlogged = self.unlogged.saturating_add(1);
        }
    }

    /// The bytes the changes of the last frame add to the frame's evidence: none without any, so
    /// a frame with no key change is hashed as it always was.
    pub(crate) fn frame_evidence(&self) -> Option<[u8; 32]> {
        let frame = self.frame();
        if frame.is_empty() && self.unlogged == 0 {
            return None;
        }
        let mut bytes = Vec::with_capacity(16 + frame.len() * 256);
        bytes.extend_from_slice(b"KEYRENAME2");
        bytes.extend_from_slice(&self.unlogged.to_le_bytes());
        bytes.extend_from_slice(&u64::try_from(frame.len()).unwrap_or(u64::MAX).to_le_bytes());
        for r in frame {
            bytes.extend_from_slice(&r.frame_ns.to_le_bytes());
            bytes.extend_from_slice(&r.decided_ns.to_le_bytes());
            bytes.push(r.kind);
            bytes.extend_from_slice(&r.old.to_le_bytes());
            bytes.extend_from_slice(&r.new.to_le_bytes());
            for n in [r.ca_alerts, r.ca_joined, r.ca_self_pairs] {
                bytes.extend_from_slice(&n.to_le_bytes());
            }
            bytes.extend_from_slice(&r.ca_start_ns.to_le_bytes());
            for n in [r.msaw_alerts, r.msaw_joined, r.controls, r.controls_removed] {
                bytes.extend_from_slice(&n.to_le_bytes());
            }
            bytes.extend_from_slice(&r.msaw_start_ns.to_le_bytes());
            bytes.push(r.alerts.len);
            bytes.extend_from_slice(&r.alerts.unlisted.to_le_bytes());
            for a in r.alerts.listed() {
                bytes.push(a.kind);
                for n in [
                    a.addr_a_before,
                    a.addr_b_before,
                    a.addr_a_after,
                    a.addr_b_after,
                ] {
                    bytes.extend_from_slice(&n.to_le_bytes());
                }
                bytes.extend_from_slice(&a.start_before_ns.to_le_bytes());
                bytes.extend_from_slice(&a.start_after_ns.to_le_bytes());
            }
            bytes.push(r.control_changes.len);
            bytes.extend_from_slice(&r.control_changes.unlisted.to_le_bytes());
            for c in r.control_changes.listed() {
                bytes.extend_from_slice(&c.id.to_le_bytes());
                bytes.push(c.kind);
                bytes.extend_from_slice(&c.alert_start_from_ns.to_le_bytes());
                bytes.extend_from_slice(&c.alert_start_to_ns.to_le_bytes());
            }
        }
        Some(oa_sha256::sha256(&bytes))
    }
}

/// Moves the entry of `old` to `new`. Where `new` has one already, `keep_old` says whether the
/// old one replaces it; either way the old key has none after.
fn move_entry<V>(
    map: &mut BTreeMap<u32, V>,
    old: u32,
    new: u32,
    keep_old: impl Fn(&V, &V) -> bool,
) {
    let Some(value) = map.remove(&old) else {
        return;
    };
    match map.get(&new) {
        Some(existing) if !keep_old(&value, existing) => {}
        _ => {
            map.insert(new, value);
        }
    }
}

/// Applies the key changes the fusion made since the last frame, then empties its record. Runs
/// once a frame, after the fusion has advanced and before the nets. Nothing without radar fusion.
pub(super) fn apply_key_renames(s: &mut Surveillance, frame_ns: i64) {
    s.key_renames.begin_frame();
    let Some(radar) = s.tracks.radar() else {
        return;
    };
    let count = radar.adoptions().len();
    for index in 0..count {
        let Some(record) = s
            .tracks
            .radar()
            .and_then(|radar| radar.adoptions().get(index).copied())
        else {
            break;
        };
        rename_key(s, &record, frame_ns);
    }
    if let Some(radar) = s.tracks.radar_mut() {
        radar.clear_adoptions();
    }
}

/// The open alerts of the key `old` that the key `new` already has an alert with the same partner
/// for, as `(addr_a, addr_b, start of the one that goes, start of the one that stands)` of the
/// pair under the new key. The earlier start stands.
fn joined_alerts(s: &Surveillance, old: u32, new: u32) -> Vec<(u32, u32, i64, i64)> {
    let open = oa_ca::ca_open(&s.ca);
    let mut joined = Vec::new();
    for alert in open.iter().filter(|a| a.addr_a == old || a.addr_b == old) {
        let partner = if alert.addr_a == old {
            alert.addr_b
        } else {
            alert.addr_a
        };
        if partner == new {
            continue;
        }
        let (addr_a, addr_b) = (partner.min(new), partner.max(new));
        for other in open
            .iter()
            .filter(|o| (o.addr_a, o.addr_b) == (addr_a, addr_b))
        {
            joined.push((
                addr_a,
                addr_b,
                alert.start_ns.max(other.start_ns),
                alert.start_ns.min(other.start_ns),
            ));
        }
    }
    joined
}

/// Lists, before the rename, what it will do to each alert that names `old`: the same rules as
/// `oa_ca::ca_rename_key` and `oa_msaw::msaw_rename_key` (the tests compare the list with the
/// alerts that result).
fn list_alert_changes(s: &Surveillance, old: u32, new: u32, list: &mut AlertChanges) {
    let open = oa_ca::ca_open(&s.ca);
    for alert in open.iter().filter(|a| a.addr_a == old || a.addr_b == old) {
        let partner = if alert.addr_a == old {
            alert.addr_b
        } else {
            alert.addr_a
        };
        let before = (alert.addr_a, alert.addr_b);
        if partner == new {
            list.push(AlertChange {
                kind: ALERT_CA_ENDED,
                addr_a_before: before.0,
                addr_b_before: before.1,
                start_before_ns: alert.start_ns,
                start_after_ns: i64::MIN,
                ..AlertChange::default()
            });
            continue;
        }
        let after = (partner.min(new), partner.max(new));
        let standing = open
            .iter()
            .find(|o| (o.addr_a, o.addr_b) == after)
            .map(|o| o.start_ns);
        list.push(AlertChange {
            kind: if standing.is_some() {
                ALERT_CA_JOINED
            } else {
                ALERT_CA_CARRIED
            },
            addr_a_before: before.0,
            addr_b_before: before.1,
            addr_a_after: after.0,
            addr_b_after: after.1,
            start_before_ns: alert.start_ns,
            start_after_ns: standing.map_or(alert.start_ns, |start| start.min(alert.start_ns)),
        });
    }
    let start_of = |key: u32| {
        s.msaw
            .as_ref()
            .and_then(|service| crate::msaw_bridge::regional_msaw_start_of(service, key))
    };
    if let Some(start) = start_of(old) {
        let standing = start_of(new);
        list.push(AlertChange {
            kind: if standing.is_some() {
                ALERT_MSAW_JOINED
            } else {
                ALERT_MSAW_CARRIED
            },
            addr_a_before: old,
            addr_a_after: new,
            start_before_ns: start,
            start_after_ns: standing.map_or(start, |other| other.min(start)),
            ..AlertChange::default()
        });
    }
}

/// Applies the given key changes as one frame's, in order, without the fusion: what
/// [`apply_key_renames`] does with the fusion's record, so the tests can give any number.
#[cfg(test)]
pub(super) fn rename_records(s: &mut Surveillance, records: &[AdoptRecord], frame_ns: i64) {
    s.key_renames.begin_frame();
    for record in records {
        rename_key(s, record, frame_ns);
    }
}

pub(super) fn rename_key(s: &mut Surveillance, record: &AdoptRecord, frame_ns: i64) {
    let (old, new) = (record.radar_key, record.addr);
    let ca_start_ns = oa_ca::ca_open(&s.ca)
        .iter()
        .filter(|a| a.addr_a == old || a.addr_b == old)
        .map(|a| a.start_ns)
        .min()
        .unwrap_or(i64::MIN);
    let msaw_start_ns = s
        .msaw
        .as_ref()
        .and_then(|service| crate::msaw_bridge::regional_msaw_start_of(service, old))
        .unwrap_or(i64::MIN);
    // The controls first, by their new keys; then those of an alert that is joined with another of
    // its pair follow the start of the one that stands.
    let mut alerts = AlertChanges::default();
    list_alert_changes(s, old, new, &mut alerts);
    let mut control_changes = ControlChanges::default();
    let controls = oa_safety::inhibit::controls_rename_key(
        &mut s.inhibits,
        old,
        new,
        frame_ns,
        &mut control_changes,
    );
    for (addr_a, addr_b, dropped_ns, kept_ns) in joined_alerts(s, old, new) {
        oa_safety::inhibit::controls_move_alert_start(
            &mut s.inhibits,
            &mut control_changes,
            addr_a,
            addr_b,
            dropped_ns,
            kept_ns,
        );
    }
    let ca = oa_ca::ca_rename_key(&mut s.ca, &mut s.alerts, old, new);
    let msaw = s
        .msaw
        .as_mut()
        .map(|service| crate::msaw_bridge::regional_msaw_rename_key(service, old, new))
        .unwrap_or_default();
    move_entry(&mut s.baro_seen, old, new, |old, new| {
        old.source_ns() > new.source_ns()
    });
    move_entry(&mut s.track_callsigns, old, new, |_, _| false);
    move_entry(&mut s.alt_conform, old, new, |_, _| false);
    move_entry(&mut s.alt_raised, old, new, |old, new| old < new);
    move_entry(&mut s.first_reports, old, new, |_, _| false);
    move_entry(&mut s.ground_transitions, old, new, |_, _| false);
    if let Some(before) = s.outage_tracks.as_mut() {
        for address in before.iter_mut().filter(|a| **a == old) {
            *address = new;
        }
    }
    s.loss.rename_key(old, new);
    s.emergency_marks.rename(old, new);
    if let Some(ledger) = s.ca_onsets.as_mut() {
        ledger.rename_key(old, new);
    }
    s.key_renames.push(KeyRename {
        frame_ns,
        decided_ns: record.t_ns,
        kind: record.kind,
        old,
        new,
        ca_alerts: ca.alerts,
        ca_start_ns,
        ca_joined: ca.merged,
        ca_self_pairs: ca.self_pairs,
        msaw_alerts: msaw.alerts,
        msaw_start_ns,
        msaw_joined: msaw.merged,
        controls: controls.pairs + controls.groups + controls.groups_joined,
        controls_removed: controls.pairs_removed,
        alerts,
        control_changes,
    });
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::indexing_slicing)]
mod evidence_tests {
    use super::*;
    use oa_safety::inhibit::ControlChange;

    fn base() -> KeyRename {
        let mut alerts = AlertChanges::default();
        alerts.push(AlertChange {
            kind: ALERT_CA_JOINED,
            addr_a_before: 1,
            addr_b_before: 2,
            addr_a_after: 3,
            addr_b_after: 4,
            start_before_ns: 5,
            start_after_ns: 6,
        });
        let mut control_changes = ControlChanges::default();
        control_changes.items[0] = ControlChange {
            id: 7,
            kind: 1,
            alert_start_from_ns: 8,
            alert_start_to_ns: 9,
        };
        control_changes.len = 1;
        KeyRename {
            frame_ns: 10,
            decided_ns: 11,
            kind: 1,
            old: 12,
            new: 13,
            ca_alerts: 1,
            ca_start_ns: 5,
            ca_joined: 1,
            ca_self_pairs: 0,
            msaw_alerts: 0,
            msaw_start_ns: i64::MIN,
            msaw_joined: 0,
            controls: 1,
            controls_removed: 0,
            alerts,
            control_changes,
        }
    }

    fn digest(rename: KeyRename) -> [u8; 32] {
        let mut record = KeyRenames::with_room().expect("room");
        record.begin_frame();
        record.push(rename);
        record.frame_evidence().expect("one change")
    }

    // Every field of the record is in the digest of its frame: changing any one changes it, and
    // the same record gives the same digest.
    // REQ: OA-REG-100
    #[test]
    fn the_digest_covers_every_field_of_the_record_including_the_listed_alerts_and_controls() {
        let reference = digest(base());
        assert_eq!(reference, digest(base()));
        type Mutation = Box<dyn Fn(&mut KeyRename)>;
        let mutations: Vec<(&str, Mutation)> = vec![
            ("frame_ns", Box::new(|r| r.frame_ns += 1)),
            ("decided_ns", Box::new(|r| r.decided_ns += 1)),
            ("kind", Box::new(|r| r.kind += 1)),
            ("old", Box::new(|r| r.old += 1)),
            ("new", Box::new(|r| r.new += 1)),
            ("ca_alerts", Box::new(|r| r.ca_alerts += 1)),
            ("ca_start_ns", Box::new(|r| r.ca_start_ns += 1)),
            ("ca_joined", Box::new(|r| r.ca_joined += 1)),
            ("ca_self_pairs", Box::new(|r| r.ca_self_pairs += 1)),
            ("msaw_alerts", Box::new(|r| r.msaw_alerts += 1)),
            ("msaw_start_ns", Box::new(|r| r.msaw_start_ns += 1)),
            ("msaw_joined", Box::new(|r| r.msaw_joined += 1)),
            ("controls", Box::new(|r| r.controls += 1)),
            ("controls_removed", Box::new(|r| r.controls_removed += 1)),
            ("alert kind", Box::new(|r| r.alerts.items[0].kind += 1)),
            (
                "alert addr_a_before",
                Box::new(|r| r.alerts.items[0].addr_a_before += 1),
            ),
            (
                "alert addr_b_before",
                Box::new(|r| r.alerts.items[0].addr_b_before += 1),
            ),
            (
                "alert addr_a_after",
                Box::new(|r| r.alerts.items[0].addr_a_after += 1),
            ),
            (
                "alert addr_b_after",
                Box::new(|r| r.alerts.items[0].addr_b_after += 1),
            ),
            (
                "alert start_before",
                Box::new(|r| r.alerts.items[0].start_before_ns += 1),
            ),
            (
                "alert start_after",
                Box::new(|r| r.alerts.items[0].start_after_ns += 1),
            ),
            ("alerts unlisted", Box::new(|r| r.alerts.unlisted += 1)),
            ("alerts len", Box::new(|r| r.alerts.len = 0)),
            (
                "control id",
                Box::new(|r| r.control_changes.items[0].id += 1),
            ),
            (
                "control kind",
                Box::new(|r| r.control_changes.items[0].kind += 1),
            ),
            (
                "control start from",
                Box::new(|r| r.control_changes.items[0].alert_start_from_ns += 1),
            ),
            (
                "control start to",
                Box::new(|r| r.control_changes.items[0].alert_start_to_ns += 1),
            ),
            (
                "controls unlisted",
                Box::new(|r| r.control_changes.unlisted += 1),
            ),
            ("controls len", Box::new(|r| r.control_changes.len = 0)),
        ];
        for (name, mutate) in &mutations {
            let mut changed = base();
            mutate(&mut changed);
            assert_ne!(digest(changed), reference, "{name} is not in the digest");
        }
        // An unused slot past the listed ones is not part of the record.
        let mut spare = base();
        spare.alerts.items[3].kind = 9;
        spare.control_changes.items[5].id = 99;
        assert_eq!(digest(spare), reference);
    }

    // The room: the record of one change holds at most eight alerts and eight controls, and the
    // record of the session 1,024 changes.
    // REQ: OA-REG-100
    #[test]
    fn a_record_lists_at_most_eight_alerts_and_counts_the_rest() {
        let mut alerts = AlertChanges::default();
        for n in 0..10u32 {
            alerts.push(AlertChange {
                kind: ALERT_CA_CARRIED,
                addr_a_before: n,
                ..AlertChange::default()
            });
        }
        assert_eq!((alerts.len, alerts.unlisted), (8, 2));
        assert_eq!(alerts.listed().len(), 8);
        assert_eq!(alerts.listed()[7].addr_a_before, 7);
        let mut record = KeyRenames::with_room().expect("room");
        record.begin_frame();
        for n in 0..KEY_RENAME_LOG_MAX + 3 {
            record.push(KeyRename {
                old: n as u32,
                ..base()
            });
        }
        assert_eq!(record.all().len(), KEY_RENAME_LOG_MAX);
        assert_eq!(record.unlogged(), 3);
        assert_eq!(
            record.all()[KEY_RENAME_LOG_MAX - 1].old,
            KEY_RENAME_LOG_MAX as u32 - 1
        );
    }
}
