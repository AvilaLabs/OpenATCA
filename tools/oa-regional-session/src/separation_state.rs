//! The separation mode's evidence as bytes, part of the rest of the surveillance (OA-REG-155). The
//! conflict-alert settings are the run's; what reads them refuses another minimum by name.

use super::*;
use crate::radar_input::MAX_RADAR_TABLE_SITES;
use crate::state_column::{column_decode, column_encode, option_decode, option_encode};
use oa_field_codec::{refuse_unless, CodecError, Dec, Enc};

/// The first table holding more than its bound, which no reader takes. The other tables never
/// exceed the room the mode was made with.
pub(crate) fn separation_over(mode: &SeparationMode) -> Option<&'static str> {
    [
        ("separation.sites", mode.sites.len()),
        ("separation.feeds", mode.feeds.len()),
    ]
    .into_iter()
    .find_map(|(name, held)| (held > MAX_RADAR_TABLE_SITES).then_some(name))
}

/// Appends what the mode holds from one frame to the next. The caller has refused a table over its
/// bound ([`separation_over`]).
pub(crate) fn separation_encode(mode: &SeparationMode, enc: &mut Enc) {
    let SeparationMode {
        // The run's: the preset, and `in_use` made from it by `SeparationMode::new`.
        cfg: _,
        in_use: _,
        // Given by the run (`regional_set_separation`): written to be held against the reader's.
        settings,
        configured,
        // Written with what the session knows of its rules.
        rules: _,
        sites,
        feeds,
        markers,
        now_ns,
        // Made from the sites' periods, as `set_sites` makes it.
        keep_ns: _,
        last,
        adsb,
        late,
        late_unheld_ns,
        pending,
        unrecorded,
        adsb_unrecorded,
        isr,
        eligible,
        ring,
        isr_addrs,
        isr_untagged,
    } = mode;
    option_encode(enc, configured.then_some(*settings), settings_encode);
    enc.usize(sites.len());
    for site in sites {
        site_encode(site, enc);
    }
    column_encode(enc, feeds, |e, feed| {
        e.u8(match feed {
            SensorFeed::Unseen => 0,
            SensorFeed::Up => 1,
            SensorFeed::Degraded => 2,
            SensorFeed::Lost => 3,
        });
    });
    column_encode(enc, markers, |e, marker| option_encode(e, marker, Enc::i64));
    enc.i64(*now_ns);
    enc.usize(last.len());
    for record in last {
        record_encode(record, enc);
    }
    column_encode(enc, adsb, adsb_encode);
    column_encode(enc, late, |e, plot| {
        let LatePlot {
            address,
            sensor,
            at_ns,
        } = plot;
        e.u32(address);
        e.u16(sensor);
        e.i64(at_ns);
    });
    enc.i64(*late_unheld_ns);
    column_encode(enc, pending, plot_encode);
    enc.u64(*unrecorded);
    enc.u64(*adsb_unrecorded);
    enc.u32(*isr);
    for list in [eligible, ring, isr_addrs] {
        column_encode(enc, list, Enc::u32);
    }
    enc.u64(*isr_untagged);
}

fn settings_encode(enc: &mut Enc, settings: SeparationSettings) {
    let SeparationSettings {
        basis,
        adsb_validated,
        feed_labels_non_direct,
    } = settings;
    enc.bool(basis == Basis::Track);
    enc.bool(adsb_validated);
    enc.bool(feed_labels_non_direct);
}

fn site_encode(site: &SiteView, enc: &mut Enc) {
    let SiteView {
        lat_deg,
        lon_deg,
        period_ns,
        label,
        range_limit_m,
        quantum_ft,
    } = site;
    enc.f64(*lat_deg);
    enc.f64(*lon_deg);
    enc.i64(*period_ns);
    enc.raw(label);
    enc.f64(*range_limit_m);
    enc.u16(*quantum_ft);
}

fn site_decode(dec: &mut Dec<'_>) -> Result<SiteView, CodecError> {
    Ok(SiteView {
        lat_deg: dec.f64()?,
        lon_deg: dec.f64()?,
        period_ns: dec.i64()?,
        label: dec.arr()?,
        range_limit_m: dec.f64()?,
        quantum_ft: dec.u16()?,
    })
}

fn record_encode(record: &Record, enc: &mut Enc) {
    let Record {
        address,
        len,
        since_ns,
        alt_ns,
        // The slots past `len` are not read.
        radars: _,
    } = record;
    enc.u32(*address);
    enc.u8(*len);
    enc.i64(*since_ns);
    enc.i64(*alt_ns);
    for run in record.held() {
        let RadarRun {
            latest_ns,
            counted_ns,
            range_m,
            sensor,
            run,
            gapped,
        } = run;
        enc.i64(*latest_ns);
        enc.i64(*counted_ns);
        enc.f32(*range_m);
        enc.u16(*sensor);
        enc.u8(*run);
        enc.bool(*gapped);
    }
}

fn record_decode(dec: &mut Dec<'_>) -> Result<Record, CodecError> {
    let address = dec.u32()?;
    let len = dec.u8()?;
    let mut record = Record::new(address, dec.i64()?);
    record.alt_ns = dec.i64()?;
    let held = record
        .radars
        .get_mut(..usize::from(len))
        .ok_or(CodecError::BadValue("separation.radars"))?;
    for slot in held {
        *slot = RadarRun {
            latest_ns: dec.i64()?,
            counted_ns: dec.i64()?,
            range_m: dec.f32()?,
            sensor: dec.u16()?,
            run: dec.u8()?,
            gapped: dec.bool()?,
        };
    }
    record.len = len;
    Ok(record)
}

fn adsb_encode(enc: &mut Enc, record: AdsbRecord) {
    let AdsbRecord {
        address,
        run,
        latest_ns,
        counted_ns,
        bad_ns,
    } = record;
    enc.u32(address);
    enc.u8(run);
    enc.i64(latest_ns);
    enc.i64(counted_ns);
    enc.i64(bad_ns);
}

fn plot_encode(enc: &mut Enc, plot: RadarReport) {
    let RadarReport {
        address,
        sensor,
        time_ns,
        lat_e7,
        lon_e7,
        alt_ft,
        late,
    } = plot;
    enc.u32(address);
    enc.u16(sensor);
    enc.i64(time_ns);
    enc.i32(lat_e7);
    enc.i32(lon_e7);
    enc.i32(alt_ft);
    enc.bool(late);
}

/// Whether each key is under the next one's, as a search of the table needs.
fn ascending<T, K: PartialOrd>(rows: &[T], key: impl Fn(&T) -> K) -> bool {
    rows.windows(2)
        .all(|pair| matches!(pair, [a, b] if key(a) < key(b)))
}

/// Reads into `mode`, new for the run's preset and given its settings, what [`separation_encode`]
/// wrote. The radars are taken from the bytes: a run tells them with its first radar call, which
/// may come after the next frame needs them.
pub(crate) fn separation_decode(
    mode: &mut SeparationMode,
    dec: &mut Dec<'_>,
) -> Result<(), CodecError> {
    let settings = option_decode(dec, |d| {
        Ok(SeparationSettings {
            basis: if d.bool()? {
                Basis::Track
            } else {
                Basis::Radar
            },
            adsb_validated: d.bool()?,
            feed_labels_non_direct: d.bool()?,
        })
    })?;
    refuse_unless(settings == mode.configured(), "separation.settings")?;
    radars_decode(mode, dec)?;
    mode.now_ns = dec.i64()?;
    evidence_decode(mode, dec)?;
    mode.unrecorded = dec.u64()?;
    mode.adsb_unrecorded = dec.u64()?;
    mode.isr = dec.u32()?;
    for (list, field) in [
        (&mut mode.eligible, "separation.eligible"),
        (&mut mode.ring, "separation.ring"),
        (&mut mode.isr_addrs, "separation.isr"),
    ] {
        let most = list.capacity();
        column_decode(dec, list, 0..=most, field, |d| d.u32())?;
        refuse_unless(ascending(list, |a| *a), field)?;
    }
    mode.isr_untagged = dec.u64()?;
    Ok(())
}

/// The radars of the table, the feed state and the latest north marker of each.
fn radars_decode(mode: &mut SeparationMode, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let count = dec.len(MAX_RADAR_TABLE_SITES, "separation.sites")?;
    let mut sites = Vec::with_capacity(count);
    for _ in 0..count {
        sites.push(site_decode(dec)?);
    }
    refuse_unless(
        mode.sites.is_empty() || mode.sites == sites,
        "separation.sites",
    )?;
    let longest = sites.iter().map(|s| s.period_ns).max().unwrap_or(0);
    mode.keep_ns = plot_age_limit_ns(longest);
    mode.sites = sites;
    mode.feeds.reserve(count);
    column_decode(
        dec,
        &mut mode.feeds,
        0..=MAX_RADAR_TABLE_SITES,
        "separation.feeds",
        |d| {
            Ok(match d.u8()? {
                0 => SensorFeed::Unseen,
                1 => SensorFeed::Up,
                2 => SensorFeed::Degraded,
                3 => SensorFeed::Lost,
                _ => return Err(CodecError::BadValue("separation.feeds")),
            })
        },
    )?;
    column_decode(
        dec,
        &mut mode.markers,
        count..=count,
        "separation.markers",
        |d| option_decode(d, |d| d.i64()),
    )
}

/// The records of each address and the plots not yet applied, each within the room the mode has.
fn evidence_decode(mode: &mut SeparationMode, dec: &mut Dec<'_>) -> Result<(), CodecError> {
    let most = mode.last.capacity();
    mode.last.clear();
    for _ in 0..dec.len(most, "separation.last")? {
        mode.last.push(record_decode(dec)?);
    }
    refuse_unless(ascending(&mode.last, |r| r.address), "separation.last")?;
    let most = mode.adsb.capacity();
    column_decode(dec, &mut mode.adsb, 0..=most, "separation.adsb", |d| {
        Ok(AdsbRecord {
            address: d.u32()?,
            run: d.u8()?,
            latest_ns: d.i64()?,
            counted_ns: d.i64()?,
            bad_ns: d.i64()?,
        })
    })?;
    refuse_unless(ascending(&mode.adsb, |r| r.address), "separation.adsb")?;
    let most = mode.late.capacity();
    column_decode(dec, &mut mode.late, 0..=most, "separation.late", |d| {
        Ok(LatePlot {
            address: d.u32()?,
            sensor: d.u16()?,
            at_ns: d.i64()?,
        })
    })?;
    refuse_unless(
        ascending(&mode.late, |p| (p.address, p.sensor)),
        "separation.late",
    )?;
    mode.late_unheld_ns = dec.i64()?;
    let most = mode.pending.capacity();
    column_decode(
        dec,
        &mut mode.pending,
        0..=most,
        "separation.pending",
        |d| {
            Ok(RadarReport {
                address: d.u32()?,
                sensor: d.u16()?,
                time_ns: d.i64()?,
                lat_e7: d.i32()?,
                lon_e7: d.i32()?,
                alt_ft: d.i32()?,
                late: d.bool()?,
            })
        },
    )
}
