#![forbid(unsafe_code)]
//! The reference display as a display under test: it reads the frame as bytes, draws it with the
//! reference display's drawing, and answers with the report it builds from what it placed. It
//! links nothing of the engine: the adaptation it draws on is given to it as bytes
//! ([`Adaptation`]).

use oa_display_interface as dif;
use oa_display_kit::{DisplayUnderTest, Reply, SilenceShown};
use oa_reference_display::display::{Display, DisplaySetup};
use oa_reference_display::report::ReportId;
use oa_reference_display::setup::{ScopeProfile, ScopeView};
use oa_reference_display::silence::silence_screen_text;
use std::time::{Duration, Instant};

/// The position the reference display reports itself as.
const POSITION: u32 = 1;

/// What the display is given to draw on: the bytes of an airspace snapshot, where the scope looks
/// and the profile of its frame.
#[derive(Clone, Debug)]
pub struct Adaptation {
    pub snapshot: Vec<u8>,
    pub view: ScopeView,
    pub profile: ScopeProfile,
    pub msaw_marker_budget: usize,
}

/// The reference display on an adaptation.
pub struct ReferenceDisplay {
    display: Display,
    /// The display's own number of its last report.
    report_seq: u64,
    /// The display's monotonic clock as the conformance kit last set it (`DisplayUnderTest::at`);
    /// a display of a real screen reads its own.
    now_ns: u64,
    /// The entries it was driven to make, for the rule of an engine that goes on for another.
    entries: dif::SwitchEntries,
}

/// A frame as the reference display drew it, and the report of the draw.
pub struct Drawn {
    pub frame: dif::PresentationFrame,
    pub report: dif::PresentationReport,
}

impl ReferenceDisplay {
    pub fn new(adaptation: &Adaptation) -> Result<Self, String> {
        let display = Display::new(&DisplaySetup {
            snapshot: &adaptation.snapshot,
            view: adaptation.view,
            profile: adaptation.profile,
            msaw_marker_budget: adaptation.msaw_marker_budget,
        })?;
        Ok(Self {
            display,
            report_seq: 0,
            now_ns: 0,
            entries: dif::SwitchEntries::default(),
        })
    }

    /// Draws `frame` and builds the report of the draw, with no time of visibility yet: the caller
    /// states when the frame was on the screen (`visible_ns`) and encodes the report with
    /// [`encode_report`]. The web demo's bridge does this when the page says it has drawn.
    pub fn draw(&mut self, frame: &[u8]) -> Result<Drawn, String> {
        let (decoded, info) = dif::decode(frame).map_err(|e| e.reason().to_owned())?;
        self.note_entries(&decoded);
        self.display.draw_at(self.now_ns, &decoded)?;
        Ok(self.reported(decoded, info.digest))
    }

    /// [`ReferenceDisplay::draw`] of the engine's newest frame, made `late_ns` ago; `None` when the
    /// display has shown it or a later one.
    pub fn draw_late(&mut self, frame: &[u8], late_ns: u64) -> Result<Option<Drawn>, String> {
        let (decoded, info) = dif::decode(frame).map_err(|e| e.reason().to_owned())?;
        self.note_entries(&decoded);
        let drawn = self.display.draw_late(self.now_ns, late_ns, &decoded)?;
        Ok(drawn.map(|_| self.reported(decoded, info.digest)))
    }

    /// Takes a frame's results, before it is drawn so that the notice is drawn with it.
    fn note_entries(&mut self, frame: &dif::PresentationFrame) {
        self.entries.take(frame);
        let count = u32::try_from(self.entries.not_made.len()).unwrap_or(u32::MAX);
        self.display.not_made(count);
    }

    /// The report of the frame just drawn.
    fn reported(&mut self, frame: dif::PresentationFrame, frame_digest: [u8; 32]) -> Drawn {
        self.report_seq += 1;
        let id = ReportId {
            frame_digest,
            position: POSITION,
            display_seq: self.report_seq,
            visible_ns: 0,
        };
        let mut report = dif::PresentationReport::default();
        self.display.report(&frame, &id, &mut report);
        Drawn { frame, report }
    }

    /// The words the last draw put on the screen (see `Display::drawn_text`).
    pub fn drawn_text(&self) -> &str {
        self.display.drawn_text()
    }

    /// The report of `drawn`, whose draw began at `start`, of a frame made `late_ns` before that.
    fn report_of(drawn: Drawn, start: Instant, late_ns: u64) -> Reply {
        // The frame became visible when the draw was done: the engine's time of it, what it was late by
        // and what the draw took.
        let since = start
            .elapsed()
            .saturating_add(Duration::from_nanos(late_ns));
        let took = i64::try_from(since.as_nanos()).unwrap_or(i64::MAX);
        let mut report = drawn.report;
        report.visible_ns = drawn.frame.header.engine_time_ns.saturating_add(took);
        Reply {
            report: encode_report(&report).ok(),
            ..Reply::default()
        }
    }
}

/// The bytes of a report.
pub fn encode_report(report: &dif::PresentationReport) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    dif::encode_report(report, &mut bytes).map_err(|e| e.reason().to_owned())?;
    Ok(bytes)
}

/// The words the display shows for a frame it refuses.
pub fn refusal_words(error: dif::DecodeError) -> String {
    if error.is_version_not_supported() {
        "INTERFACE VERSION NOT SUPPORTED".to_owned()
    } else {
        error.reason().to_owned()
    }
}

impl DisplayUnderTest for ReferenceDisplay {
    fn present(&mut self, frame: &[u8]) -> Reply {
        if let Err(error) = dif::decode(frame) {
            return Reply {
                refused: Some(refusal_words(error)),
                ..Reply::default()
            };
        }
        let start = Instant::now();
        // A frame that reads and cannot be drawn gives no report; the kit names it.
        self.draw(frame).map_or_else(
            |_| Reply::default(),
            |drawn| Self::report_of(drawn, start, 0),
        )
    }

    /// A frame that cannot be drawn is waited past: the next one is refused by [`Self::present`].
    fn present_late(&mut self, frame: &[u8], late_ns: u64) -> Option<Reply> {
        let start = Instant::now();
        let drawn = self.draw_late(frame, late_ns).ok()??;
        Some(Self::report_of(drawn, start, late_ns))
    }

    fn enter(&mut self, entry: &dif::EntryRequest) -> Option<Vec<u8>> {
        let mut bytes = Vec::new();
        dif::encode_request(entry, &mut bytes).ok()?;
        // The request goes out; while the picture is not live it is shown as not confirmed.
        self.display.entered(self.now_ns).ok()?;
        self.entries.entered(entry.display_seq);
        Some(bytes)
    }

    fn at(&mut self, mono_ns: u64) {
        self.now_ns = mono_ns;
    }

    fn silence(&mut self) -> Option<SilenceShown> {
        self.display.silence(self.now_ns).ok()?;
        let screen = self.display.silence_screen();
        // What the display says is what it placed: the words on the notice's list, and the age
        // in them, not the state the rule gave.
        let words = silence_screen_text(screen);
        let not_made = words.contains("NOT MADE");
        Some(SilenceShown {
            shown: words.contains("NO FRAME FOR") || words.contains("NO PICTURE"),
            age_ns: age_in_words(words),
            picture_kept: self.display.picture_kept(),
            entries_unanswered: screen.entries_unanswered,
            entries_not_made: Some(if not_made { screen.entries_not_made } else { 0 }),
        })
    }
}

/// The age the notice states, in nanoseconds: the number after `NO FRAME FOR ` to a tenth of a
/// second; 0 when the words state none (the notice of no frame at all).
fn age_in_words(words: &str) -> u64 {
    let Some(rest) = words.split("NO FRAME FOR ").nth(1) else {
        return 0;
    };
    let number: String = rest
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let (whole, tenth) = number.split_once('.').unwrap_or((&number, "0"));
    let whole: u64 = whole.parse().unwrap_or(0);
    let tenth: u64 = tenth.parse().unwrap_or(0);
    whole
        .saturating_mul(1_000_000_000)
        .saturating_add(tenth.saturating_mul(100_000_000))
}
