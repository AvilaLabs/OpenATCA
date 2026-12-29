//! What each source of a recording is to the adapter, and the metering publication (TBFM) as one:
//! what each section of a message says that a session holds, as the `METER` row
//! [`crate::meter::meter_line`] writes, of the flight source and in its order of receipt
//! (OA-REG-159).

use super::*;
use crate::meter::{meter_line, meter_of};

/// Sections of one publication message read at once; more are counted as lost to capacity.
const MAX_SECTIONS: usize = 4096;

pub(super) fn quarantine_source(source: RecordingSource) -> InputSource {
    match source {
        RecordingSource::Adsb => InputSource::Surveillance,
        RecordingSource::Sfdps | RecordingSource::Tbfm => InputSource::FlightData,
    }
}

pub(super) fn provenance_row_locator(origin: EventProvenance) -> Result<u32, AdapterError> {
    let row = match origin.source {
        RecordingSource::Adsb | RecordingSource::Tbfm => origin.emitted_item_ordinal,
        RecordingSource::Sfdps => origin.emitted_item_ordinal / (MAX_OPS_PER_MESSAGE as u32),
    };
    row.checked_add(1)
        .filter(|value| *value < QUARANTINE_FRAME_ROW_LOCATOR)
        .ok_or(AdapterError::WorkBudget)
}

impl RecordedFrameAdapter<'_> {
    /// A message that cannot be read, or an entry of it refused, is quarantined; a row stamped
    /// after its receipt is refused and counted, as the flight feed's are.
    pub(super) fn adapt_tbfm_frame(
        &mut self,
        frame: &RecordedFrame,
        issue_receipt_ns: i64,
        frame_started: Instant,
    ) -> Result<(), AdapterError> {
        self.initialize_sfdps_state()?;
        let parser = self.parser.as_mut().ok_or(AdapterError::UnsupportedEvent)?;
        let mut rows = oa_tbfm::new_rows(MAX_SECTIONS, oa_sealed::sealed_drop_window());
        let read = parser
            .parse(&frame.payload)
            .ok()
            .and_then(|doc| oa_tbfm::decode_doc_prefix(&doc, &mut rows).ok());
        let refused = read.as_ref().map_or(1, |outcome| outcome.rejected);
        if refused > 0 {
            self.quarantine_frame(frame, REASON_INPUT_INVALID, refused, frame_started)?;
        }
        let lost = u64::from(read.map_or(0, |outcome| outcome.dropped));
        let counts = &mut self.out.counts;
        counts.output_capacity_refusals = counts.output_capacity_refusals.saturating_add(lost);
        let sections = (0..oa_tbfm::rows_len(&rows)).filter_map(|i| oa_tbfm::row_at(&rows, i));
        for (ordinal, row) in (0u32..).zip(sections) {
            let Some(meter) = meter_of(&row) else {
                continue;
            };
            let source_ns = row.msg_ms.saturating_mul(1_000_000);
            let counts = &mut self.out.counts;
            if source_ns > frame.receipt_ns {
                counts.source_after_receipt = counts.source_after_receipt.saturating_add(1);
                continue;
            }
            let line = meter_line(
                &meter,
                frame.receipt_ns,
                source_ns,
                self.next_flight_sequence,
                oa_tbfm::name_str(&meter.source),
            );
            let Ok(mut event) = crate::input::parse_event_line(&line) else {
                counts.invalid_operation_time = counts.invalid_operation_time.saturating_add(1);
                continue;
            };
            if self.out.events.len() >= self.max_events {
                counts.output_capacity_refusals = counts.output_capacity_refusals.saturating_add(1);
                continue;
            }
            event.receipt_ns = issue_receipt_ns;
            self.next_flight_sequence = self
                .next_flight_sequence
                .checked_add(1)
                .ok_or(AdapterError::CountOverflow)?;
            self.out
                .events
                .try_reserve(1)
                .and_then(|()| self.out.provenance.try_reserve(1))
                .map_err(|_| AdapterError::AllocationRefused)?;
            self.out.events.push(event);
            self.out.provenance.push(EventProvenance {
                source: frame.source,
                stream_index: frame.stream_index,
                frame_sequence: frame.sequence,
                input_receipt_ns: frame.receipt_ns,
                jms_timestamp_ms: frame.jms_timestamp_ms,
                mono_ns: frame.mono_ns,
                oaf_flags: frame.oaf_flags,
                frame_byte_offset: frame.byte_offset,
                skipped_before: frame.skipped_before,
                emitted_item_ordinal: ordinal,
                native_flags: 0,
                native_source: [0, 0],
            });
        }
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::input::parse_event_line;
    use crate::recordings::append_recorded_event_row;
    use crate::recordings_stream::{stream_normalized_events, StreamInput};

    /// 14 November 2026, 18:00 UTC.
    const AT_S: i64 = 1_794_679_200;

    /// A made-up publication message `after` seconds past [`AT_S`] that schedules one flight at
    /// 19:00 at one fix.
    fn message(after: i64) -> String {
        let ns = "urn:us:gov:dot:faa:atm:tfm:tbfmmeteringpublication:1.1.0";
        let at = format!("2026-11-14T18:{:02}:{:02}.000Z", after / 60, after % 60);
        format!(
            "<env xmlns=\"{ns}\" envTime=\"{at}\" envSrce=\"TMA.ZAU.FAA.GOV\">\
             <tma msgTime=\"{at}\" msgId=\"1\"><air tmaId=\"T00001\" apt=\"QQA\" dap=\"QQB\" \
             aid=\"TST123\" airType=\"AMD\"><sta><mfx>FIXAA</mfx>\
             <sta_sfx>2026-11-14T19:00:00Z</sta_sfx></sta></air></tma></env>"
        )
    }

    /// The rows the importer makes of a recording of the publication alone, one message at each
    /// of `after`, its last `cut` bytes gone.
    fn imported(name: &str, after: &[i64], cut: usize) -> Result<Vec<NormalizedEvent>, String> {
        let mut bytes = Vec::new();
        for (sequence, after) in after.iter().enumerate() {
            let payload = message(*after);
            let received_ns = (AT_S + after) * 1_000_000_000 + 500_000_000;
            let mut frame = vec![0; oa_feed::HEADER_LEN + payload.len() + oa_feed::TRAILER_LEN];
            let kind = oa_feed::Kind::Message as u8;
            let len = oa_feed::encode_frame(
                &mut frame,
                kind,
                0,
                sequence as u64,
                received_ns,
                0,
                payload.as_bytes(),
            )
            .unwrap();
            bytes.extend_from_slice(&frame[..len]);
        }
        bytes.truncate(bytes.len() - cut);
        let path = std::env::temp_dir().join(format!("oa-tbfm-{name}-{}.oaf", std::process::id()));
        std::fs::write(&path, bytes).unwrap();
        let inputs = [StreamInput {
            source: RecordingSource::Tbfm,
            path: path.clone(),
        }];
        let mut events = Vec::new();
        let read = stream_normalized_events(&inputs, None, *b"ZAU\0", |event, _, _| {
            events.push(event);
            Ok(())
        });
        std::fs::remove_file(path).unwrap();
        read.map(|_| events)
    }

    // Derivation: two messages 120 s apart, past the gap that marks a feed down, give two rows of
    // the flight source in order, each at the cutoff after its receipt, with no FEED row; each row
    // written out reads back as the same event, which is the session's row.
    // REQ: OA-REG-159
    #[test]
    fn a_recording_of_the_publication_alone_becomes_meter_rows_across_a_gap() {
        let events = imported("gap", &[0, 120], 0).unwrap();
        assert_eq!(events.len(), 2);
        for (sequence, (event, after)) in events.iter().zip([0, 120]).enumerate() {
            assert_eq!(event.source, SourceKind::Flight);
            assert_eq!(event.sequence, sequence as u64);
            assert_eq!(event.receipt_ns, (AT_S + after + 1) * 1_000_000_000);
            assert_eq!(event.source_ns, (AT_S + after) * 1_000_000_000);
            let EventKind::Meter(meter) = event.kind else {
                panic!("not a meter row");
            };
            assert_eq!(&meter.source, b"ZAU\0");
            assert_eq!(meter.sta_s, AT_S + 3600);
            let mut row = String::new();
            append_recorded_event_row(&mut row, event, &crate::input::RouteTexts::new()).unwrap();
            assert_eq!(parse_event_line(row.trim_end()).unwrap(), *event);
        }
    }

    // Derivation: a file whose last frame is cut short is refused, as a flight feed's is; no
    // import of it can pass for a whole one.
    // REQ: OA-REG-159
    #[test]
    fn a_recording_of_the_publication_that_ends_early_is_refused() {
        let refused = imported("cut", &[0, 1], 10).unwrap_err();
        assert!(refused.contains("truncated OAF segment"), "{refused}");
    }
}
