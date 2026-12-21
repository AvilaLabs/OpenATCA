//! Merges per-site CAT048 files into a recording as radar rows (R3). Shell (B1, B3, B7).
//!
//! The importer's other output, `normalized.tsv`, is a version-1 recording. This takes it and the
//! radar files of a `oa-sensorsim --grid` run (`sites.tsv` and one `.cat048` file per site) and
//! writes one version-2 recording ([`crate::radar_input`]): the ordinary rows in their order and
//! the radar rows in receipt order among them.
//!
//! * **Receipt time.** A radar plot has no receipt clock of its own, so its receipt is the time of
//!   day in its record resolved against the date of the recording's first row, on the day nearest
//!   that row (`oa_track::cat048`, the one decoder). A record that cannot be placed (a source not
//!   in the table, no time or position, a range outside what the tracker takes, a time of day not
//!   within 12 hours of the date) is counted by reason and not written.
//! * **Tie rule.** At an equal receipt time the ordinary rows come first, then the radar rows by
//!   SAC, then SIC, then their order in the files. The session reads the two separately, so the
//!   rule only fixes the file, but it is the same on every run.
//! * **Radar-only.** `drop_surveillance` leaves out every ordinary row whose source is
//!   `SURVEILLANCE`: the ADS-B positions, ground rows and feed states.

use oa_asterix::{decode_stream, encode_block, Block};
use oa_track::cat048::{cat048_to_plots, SensorPlot, SessionWindow};

use crate::radar_input::{
    parse_sites, serialize_row, RadarRow, RadarSites, MAX_RADAR_ROWS, RS2_HEADER, SITES_TAG,
};

/// Most bytes in the merged recording (the recorded-hour session input limit).
pub const MAX_MERGED_BYTES: usize = crate::recordings_cli::MAX_RECORDED_HOUR_BYTES;
/// Half a day less 1 ns: the widest window the one decoder accepts, so a time of day is placed
/// on the day nearest the recording's first row.
const PLACEMENT_WINDOW_NS: i64 = 86_400_000_000_000 / 2 - 1;

/// What the merge read and wrote. A7.2: cold struct.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeReport {
    pub anchor_ns: i64,
    pub files: u64,
    pub blocks: u64,
    /// CAT048 and CAT034 records read from the files.
    pub records: u64,
    /// CAT034 service records read, and of those the rows written (north markers, sector
    /// crossings and other types alike; both are included in `records` and `rows_written`).
    pub service_records: u64,
    pub service_rows_written: u64,
    /// Radar rows written. `records == rows_written` plus the refusals below.
    pub rows_written: u64,
    pub unknown_source: u64,
    pub missing_position: u64,
    pub missing_time: u64,
    pub out_of_range: u64,
    pub outside_window: u64,
    /// Records in CAT021 and CAT062 blocks: not plots, not written.
    pub other_category_records: u64,
    pub base_rows_kept: u64,
    pub base_rows_dropped_surveillance: u64,
    pub output_bytes: u64,
}

impl MergeReport {
    /// The report as a tab-separated file.
    pub fn tsv(&self, sites_sha256: &str, sites_name: &str) -> String {
        format!(
            "OA_RADAR_MERGE_REPORT\t1\nsites_sha256\t{sites_sha256}\nsites_name\t{sites_name}\nanchor_ns\t{}\nfiles\t{}\nblocks\t{}\nrecords\t{}\nservice_records\t{}\nservice_rows_written\t{}\nrows_written\t{}\nunknown_source\t{}\nmissing_position\t{}\nmissing_time\t{}\nout_of_range\t{}\noutside_window\t{}\nother_category_records\t{}\nbase_rows_kept\t{}\nbase_rows_dropped_surveillance\t{}\noutput_bytes\t{}\nrow_cap\t{MAX_RADAR_ROWS}\nbyte_cap\t{MAX_MERGED_BYTES}\n",
            self.anchor_ns,
            self.files,
            self.blocks,
            self.records,
            self.service_records,
            self.service_rows_written,
            self.rows_written,
            self.unknown_source,
            self.missing_position,
            self.missing_time,
            self.out_of_range,
            self.outside_window,
            self.other_category_records,
            self.base_rows_kept,
            self.base_rows_dropped_surveillance,
            self.output_bytes
        )
    }
}

/// One radar record placed in time: held by position in an arena of block bytes.
struct Placed {
    receipt_ns: i64,
    sac: u8,
    sic: u8,
    offset: usize,
    len: usize,
}

fn receipt_of(line: &str) -> Result<i64, String> {
    line.split('\t')
        .nth(1)
        .and_then(|t| t.parse::<i64>().ok())
        .filter(|t| *t >= 0)
        .ok_or_else(|| "an ordinary row has no receipt time".to_owned())
}

/// Places one CAT034 record: its time of day resolved against the window, one record to a block.
fn place_service(
    sites: &RadarSites,
    window: &SessionWindow,
    record: oa_asterix::cat034::Cat034,
    file: usize,
    report: &mut MergeReport,
    (placed, arena): (&mut Vec<Placed>, &mut Vec<u8>),
) -> Result<(), String> {
    report.records += 1;
    report.service_records += 1;
    let (sac, sic) = (record.source.sac, record.source.sic);
    if sites.sensor(sac, sic).is_none() {
        report.unknown_source += 1;
        return Ok(());
    }
    let Some(tod) = record.time_of_day else {
        report.missing_time += 1;
        return Ok(());
    };
    let Some(receipt_ns) = window.resolve(tod) else {
        report.outside_window += 1;
        return Ok(());
    };
    let bytes = encode_block(&Block::Cat034(vec![record]))
        .map_err(|e| format!("CAT034 file {}: record re-encode: {e}", file + 1))?;
    if placed.len() as u64 >= MAX_RADAR_ROWS {
        return Err(format!(
            "radar rows: {} would pass the limit of {MAX_RADAR_ROWS}",
            placed.len() + 1
        ));
    }
    placed.push(Placed {
        receipt_ns,
        sac,
        sic,
        offset: arena.len(),
        len: bytes.len(),
    });
    arena.extend_from_slice(&bytes);
    report.service_rows_written += 1;
    Ok(())
}

/// Places every record of `files` ([`decode_stream`] each) against `anchor_ns`.
fn place_records(
    sites: &RadarSites,
    files: &[Vec<u8>],
    anchor_ns: i64,
    report: &mut MergeReport,
) -> Result<(Vec<Placed>, Vec<u8>), String> {
    let window = SessionWindow::new(anchor_ns, PLACEMENT_WINDOW_NS)
        .map_err(|_| "the recording's first receipt is outside the tracker's time limit")?;
    let mut placed = Vec::new();
    let mut arena = Vec::new();
    for (n, file) in files.iter().enumerate() {
        report.files += 1;
        let blocks =
            decode_stream(file).map_err(|e| format!("CAT048/CAT034 file {}: {e}", n + 1))?;
        for block in blocks {
            report.blocks += 1;
            let records = match block {
                Block::Cat034(records) => {
                    for record in records {
                        place_service(
                            sites,
                            &window,
                            record,
                            n,
                            report,
                            (&mut placed, &mut arena),
                        )?;
                    }
                    continue;
                }
                Block::Cat048(records) => records,
                Block::Cat021(r) => {
                    report.records += r.len() as u64;
                    report.other_category_records += r.len() as u64;
                    continue;
                }
                Block::Cat019(r) => {
                    report.records += r.len() as u64;
                    report.other_category_records += r.len() as u64;
                    continue;
                }
                Block::Cat020(r) => {
                    report.records += r.len() as u64;
                    report.other_category_records += r.len() as u64;
                    continue;
                }
                Block::Cat062(r) => {
                    report.records += r.len() as u64;
                    report.other_category_records += r.len() as u64;
                    continue;
                }
            };
            for record in records {
                report.records += 1;
                let (sac, sic) = (record.source.sac, record.source.sic);
                let bytes = encode_block(&Block::Cat048(vec![record]))
                    .map_err(|e| format!("CAT048 file {}: record re-encode: {e}", n + 1))?;
                let Some(table) = sites.table_of(sac) else {
                    report.unknown_source += 1;
                    continue;
                };
                let mut out = [SensorPlot::EMPTY; 1];
                let c = cat048_to_plots(&bytes, table, &window, &mut out);
                match out.first() {
                    Some(plot) if c.plots == 1 => {
                        if placed.len() as u64 >= MAX_RADAR_ROWS {
                            return Err(format!(
                                "radar rows: {} would pass the limit of {MAX_RADAR_ROWS}",
                                placed.len() + 1
                            ));
                        }
                        placed.push(Placed {
                            receipt_ns: plot.plot.time_ns,
                            sac,
                            sic,
                            offset: arena.len(),
                            len: bytes.len(),
                        });
                        arena.extend_from_slice(&bytes);
                    }
                    _ => {
                        report.unknown_source += c.unknown_source;
                        report.missing_position += c.missing_position;
                        report.missing_time += c.missing_time;
                        report.out_of_range += c.out_of_range;
                        report.outside_window += c.outside_window;
                    }
                }
            }
        }
    }
    Ok((placed, arena))
}

/// Merges the CAT048 `files` of the sites in `sites_bytes` into the version-1 recording
/// `base_text`. `sites_name` is the plain file name the recording will name its table by.
pub fn merge_recording(
    base_text: &str,
    sites_name: &str,
    sites_bytes: &[u8],
    files: &[Vec<u8>],
    drop_surveillance: bool,
) -> Result<(String, MergeReport), String> {
    merge_capped(
        base_text,
        sites_name,
        sites_bytes,
        files,
        drop_surveillance,
        MAX_MERGED_BYTES,
    )
}

/// [`merge_recording`] with the output cap given, so the refusal past it can be tested small.
fn merge_capped(
    base_text: &str,
    sites_name: &str,
    sites_bytes: &[u8],
    files: &[Vec<u8>],
    drop_surveillance: bool,
    max_bytes: usize,
) -> Result<(String, MergeReport), String> {
    if !crate::radar_input::is_plain_file_name(sites_name) {
        return Err("the site table's name is not a plain file name".into());
    }
    let sites = parse_sites(sites_bytes).map_err(|e| e.to_string())?;
    let digest = oa_sha256::to_hex(&oa_sha256::sha256(sites_bytes));
    let mut lines = base_text.split_inclusive('\n');
    if lines.next().map(|l| l.trim_end_matches(['\r', '\n']))
        != Some(crate::radar_input::RS1_HEADER)
    {
        return Err("the ordinary recording is not OA-RS<TAB>1".into());
    }
    let base: Vec<&str> = lines
        .filter(|l| !l.trim_end_matches(['\r', '\n']).is_empty())
        .collect();
    let anchor_ns = receipt_of(base.first().ok_or("the ordinary recording has no rows")?)?;
    let mut report = MergeReport {
        anchor_ns,
        ..MergeReport::default()
    };
    let (mut placed, arena) = place_records(&sites, files, anchor_ns, &mut report)?;
    // Receipt, then SAC, then SIC; the sort is stable, so file order breaks the last tie.
    placed.sort_by_key(|p| (p.receipt_ns, p.sac, p.sic));
    report.rows_written = placed.len() as u64;

    let mut out = format!("{RS2_HEADER}\n{SITES_TAG}\t{digest}\t{sites_name}\n");
    let mut next = placed.iter().peekable();
    let emit = |out: &mut String, p: &Placed| -> Result<(), String> {
        let block = arena
            .get(p.offset..p.offset + p.len)
            .ok_or("radar arena bounds")?;
        out.push_str(&serialize_row(&RadarRow {
            receipt_ns: p.receipt_ns,
            sac: p.sac,
            sic: p.sic,
            block: block.to_vec(),
        }));
        out.push('\n');
        Ok(())
    };
    for line in base {
        let receipt = receipt_of(line)?;
        // Radar rows strictly before this row first; rows at its receipt wait for the next
        // later row (or the end), so they follow every ordinary row of their receipt.
        while let Some(p) = next.next_if(|p| p.receipt_ns < receipt) {
            emit(&mut out, p)?;
        }
        if drop_surveillance && line.split('\t').nth(4) == Some("SURVEILLANCE") {
            report.base_rows_dropped_surveillance += 1;
            continue;
        }
        report.base_rows_kept += 1;
        out.push_str(line);
        if !line.ends_with('\n') {
            out.push('\n');
        }
    }
    for p in next {
        emit(&mut out, p)?;
    }
    if out.len() > max_bytes {
        return Err(format!(
            "merged recording is {} bytes with {} radar rows; the limit is {max_bytes}",
            out.len(),
            report.rows_written
        ));
    }
    report.output_bytes = out.len() as u64;
    Ok((out, report))
}

#[cfg(test)]
#[path = "radar_merge_tests.rs"]
mod tests;
