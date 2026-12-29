//! The folders a console watches, and what of them goes into the input log before a cutoff.

use std::path::Path;

use super::{LogInput, SessionRunner};

impl SessionRunner {
    /// Turns weather on before the first cutoff and watches its directory (OA-WX-021). Nothing
    /// without the option: no byte.
    pub(super) fn start_weather(
        &mut self,
        weather: Option<(&Path, crate::weather::WeatherSetup)>,
        wait: bool,
    ) -> Result<(), String> {
        self.folders_wait = wait;
        let Some((dir, setup)) = weather else {
            return Ok(());
        };
        self.strict(&LogInput::WeatherSetup(setup))?;
        let store = self.log_path.as_deref().map(crate::weather::store_of);
        self.weather = Some(crate::weather::WeatherWatch::new(
            dir.to_path_buf(),
            store,
            wait,
        ));
        Ok(())
    }

    /// Watches the file of legacy statements (OA-MIG-505); nothing without the option.
    pub(super) fn start_legacy(&mut self, path: Option<&Path>, wait: bool) {
        self.legacy = path.map(|path| crate::legacy_feed::watch(path.to_path_buf(), wait));
    }

    /// Gives the engine what the watched folders have at `receipt_ns`, through the log: the
    /// weather directory (OA-WX-021), the altimeter folder of the MSAW files (OA-MSAW-094) and the
    /// notice folder of the area file (OA-DSP-204).
    pub(super) fn feed_folders(&mut self, receipt_ns: i64) -> Result<(), String> {
        let weather = self.weather.as_mut();
        let found = weather.map(|watch| watch.before_cutoff(receipt_ns));
        for event in found.into_iter().flatten() {
            let input = crate::weather::take(&mut self.runtime, event);
            self.strict(&input)?;
        }
        let log = self.log_path.as_deref();
        let wait = self.folders_wait;
        for input in crate::msaw_bridge::altimeter::poll(&mut self.runtime, receipt_ns, log, wait) {
            self.strict(&input)?;
        }
        let log = self.log_path.as_deref();
        for input in crate::notam_sua::poll(&mut self.runtime, receipt_ns, log, wait) {
            self.strict(&input)?;
        }
        self.feed_legacy(receipt_ns)?;
        Ok(())
    }
}
