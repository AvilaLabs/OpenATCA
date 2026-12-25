//! The weather feed: the state a session keeps between frames (OA-WX-015). Pure; the
//! caller reads the files and says what time it is.
//!
//! The feed holds the last good file as its samples (shared, not copied, by a clone of the feed)
//! and as its cut rectangles, which are made again when the window or the centre changes, the
//! count of files refused and the last reason. A file the decoder or the window refuses leaves
//! the last good layer drawn, until it is stale, with the header stating the refusal; no error
//! reaches the caller as anything but a header state.
//!
//! **Age never goes back.** The clock the feed is given may step back (the engine's frame time is
//! its input, and an input can be wrong); the age of the data may not. The feed adds up the
//! forward movement between the readings it is given, so a file goes on ageing after a step back,
//! and its age is never less than the time since its valid time at the newest reading.
//!
//! **A file waits for the layer.** An offered file is neither judged nor cut: both are done when the
//! layer is next asked for. So its valid time is held against the clock of the frame that first
//! shows it, never of the frame before, and it is cut to the view as it then is.
//!
//! **A file that could not be had.** A replay whose store lacks a file says so with
//! [`WeatherFeed::lose`]; the picture is not the session's from there until a later file is the
//! one held ([`WeatherFeed::lost`]).

use crate::error::WxError;
use crate::layer::{cut, Config, Cut, Freshness, Layer, Window, FUTURE_TOLERANCE_S};
use crate::mrms::{decode_gz, Mosaic};
use crate::notice::{self, Trouble};
use std::sync::Arc;

/// The files that may wait for the layer; past it the oldest is passed over. Ours: a session offers
/// one a frame.
pub(crate) const WAITING_MAX: usize = 2;

/// A file that was accepted.
#[derive(Clone, Debug)]
// A7.2: cold struct, size guard waived
pub(crate) struct Good {
    pub(crate) valid_s: i64,
    /// Its age at the last clock reading, seconds.
    pub(crate) age_s: i64,
    /// Which of the files offered it is.
    pub(crate) offered: u32,
    pub(crate) mosaic: Arc<Mosaic>,
    /// What the present view makes of it; `None` until the layer is next asked for.
    pub(crate) cut: Option<Result<Cut, WxError>>,
}

/// The weather a session holds, and what it has refused.
#[derive(Clone, Debug)]
// A7.2: cold struct, size guard waived
pub struct WeatherFeed {
    pub(crate) cfg: Config,
    pub(crate) good: Option<Good>,
    /// The files offered since the last layer, in that order, each with its number.
    pub(crate) waiting: Vec<(u32, Arc<Mosaic>)>,
    /// The files offered.
    pub(crate) offered: u32,
    /// How many had been offered when one could not be had.
    pub(crate) lost_at: Option<u32>,
    /// The newest clock reading given, which may be earlier than one before it.
    pub(crate) now_s: Option<i64>,
    pub(crate) accepted: u32,
    pub(crate) refused: u32,
    pub(crate) passed_over: u32,
    /// Why the newest offer was refused; `None` when it was not (or none came).
    pub(crate) last_error: Option<String>,
    /// What else is wrong with the input, a bit for each [`Trouble`].
    pub(crate) troubles: u8,
}

impl WeatherFeed {
    /// A feed with nothing, for `cfg`.
    pub fn new(cfg: Config) -> WeatherFeed {
        WeatherFeed {
            cfg,
            good: None,
            waiting: Vec::new(),
            offered: 0,
            lost_at: None,
            now_s: None,
            accepted: 0,
            refused: 0,
            passed_over: 0,
            last_error: None,
            troubles: 0,
        }
    }

    /// The files accepted so far.
    pub fn accepted(&self) -> u32 {
        self.accepted
    }

    /// The files refused so far.
    pub fn refused(&self) -> u32 {
        self.refused
    }

    /// The files passed over because a newer one, or one of the same time, was held.
    pub fn passed_over(&self) -> u32 {
        self.passed_over
    }

    /// Why the newest file offered was refused, `None` when it was not.
    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// The valid time of the file held, if any.
    pub fn valid_s(&self) -> Option<i64> {
        self.good.as_ref().map(|g| g.valid_s)
    }

    /// The newest clock reading given.
    pub fn now_s(&self) -> Option<i64> {
        self.now_s
    }

    /// Takes a clock reading: the held file ages by the forward movement since the last one.
    pub fn tick(&mut self, now_s: i64) {
        let forward = self
            .now_s
            .map_or(0, |last| now_s.saturating_sub(last).max(0));
        self.now_s = Some(now_s);
        if let Some(g) = self.good.as_mut() {
            let since_valid = now_s.saturating_sub(g.valid_s).max(0);
            g.age_s = g.age_s.saturating_add(forward).max(since_valid);
        }
    }

    /// Offers the bytes of one gzip file of the product (as NOAA publishes it).
    pub fn offer_gz(&mut self, gz: &[u8]) -> Result<(), WxError> {
        match decode_gz(gz) {
            Ok(m) => {
                self.offer_mosaic(m);
                Ok(())
            }
            Err(e) => self.refuse(e),
        }
    }

    /// Refuses a file of `bytes` bytes that was too long to be read.
    pub fn offer_too_long(&mut self, bytes: u64) -> Result<(), WxError> {
        self.refuse(WxError::BadMessageLength(bytes))
    }

    /// Offers a decoded mosaic, to be judged by the clock of the next layer. One that is not after
    /// the held one in valid time is passed over: it is counted and changes nothing.
    pub fn offer_mosaic(&mut self, m: impl Into<Arc<Mosaic>>) {
        let mosaic = m.into();
        self.offered = self.offered.saturating_add(1);
        if self.is_past(&mosaic) {
            self.passed_over = self.passed_over.saturating_add(1);
            return;
        }
        if self.waiting.len() >= WAITING_MAX {
            self.waiting.remove(0);
            self.passed_over = self.passed_over.saturating_add(1);
        }
        self.waiting.push((self.offered, mosaic));
        self.last_error = None;
    }

    /// Whether `mosaic` is not after the held file.
    fn is_past(&self, mosaic: &Mosaic) -> bool {
        self.good
            .as_ref()
            .is_some_and(|g| mosaic.valid_s <= g.valid_s)
    }

    /// Judges the files that wait by the clock reading `now_s`, in the order they came.
    fn judge(&mut self, now_s: i64) {
        let mut refused = None;
        for (offered, mosaic) in std::mem::take(&mut self.waiting) {
            let valid_s = mosaic.valid_s;
            let ahead = valid_s.saturating_sub(now_s);
            if self.is_past(&mosaic) {
                self.passed_over = self.passed_over.saturating_add(1);
            } else if ahead > FUTURE_TOLERANCE_S {
                refused = Some(WxError::FutureData { ahead_s: ahead }.to_string());
                self.refused = self.refused.saturating_add(1);
            } else {
                self.good = Some(Good {
                    valid_s,
                    age_s: now_s.saturating_sub(valid_s).max(0),
                    offered,
                    mosaic,
                    cut: None,
                });
                self.accepted = self.accepted.saturating_add(1);
                refused = None;
            }
        }
        // A refusal that came after these files were offered stands.
        self.last_error = refused.or(self.last_error.take());
    }

    /// A file that was offered in the session this one repeats could not be had.
    pub fn lose(&mut self) {
        self.lost_at = Some(self.offered);
    }

    /// Whether what is shown is not what that session showed: a file could not be had and none
    /// offered after it is held yet.
    pub fn lost(&self) -> bool {
        self.lost_at
            .is_some_and(|at| self.good.as_ref().is_none_or(|g| g.offered <= at))
    }

    /// A file was refused for `reason`, by whoever read it.
    pub fn refuse_words(&mut self, reason: &str) {
        self.refused = self.refused.saturating_add(1);
        self.last_error = Some(reason.to_owned());
    }

    fn refuse(&mut self, e: WxError) -> Result<(), WxError> {
        self.refuse_words(&e.to_string());
        Err(e)
    }

    /// States `trouble` until it is cleared.
    pub fn set_trouble(&mut self, trouble: Trouble) {
        self.troubles |= 1 << (trouble as u8);
    }

    /// Clears `trouble`.
    pub fn clear_trouble(&mut self, trouble: Trouble) {
        self.troubles &= !(1 << (trouble as u8));
    }

    /// Looks at `window` from `centre` from now on. The held file is cut again when either moved,
    /// so that what comes into view is drawn or said to have no coverage, not left blank.
    pub fn set_view(&mut self, window: Window, centre: Option<(i32, i32)>) {
        if self.cfg.window == window && self.cfg.centre == centre {
            return;
        }
        self.cfg.window = window;
        self.cfg.centre = centre;
        if let Some(g) = self.good.as_mut() {
            g.cut = None;
        }
    }

    /// The bytes the held file takes, and the rectangles it was cut to, and those that wait.
    pub fn owned_bytes(&self) -> usize {
        let waiting = self.waiting.iter().map(|(_, m)| m.owned_bytes());
        waiting.sum::<usize>()
            + self.good.as_ref().map_or(0, |g| {
                let cells = match &g.cut {
                    Some(Ok(cut)) => cut.cells.capacity(),
                    _ => 0,
                };
                let rectangle = core::mem::size_of::<crate::layer::Cell>();
                g.mosaic
                    .owned_bytes()
                    .saturating_add(cells.saturating_mul(rectangle))
            })
    }

    /// The configuration the feed cuts to.
    pub fn config(&self) -> &Config {
        &self.cfg
    }

    /// The layer at the clock reading `now_s`, which the feed takes first. Rebuilt for every frame:
    /// its age and its stale rule move with the clock whether or not a file came.
    pub fn layer(&mut self, now_s: i64) -> Layer {
        self.tick(now_s);
        self.judge(now_s);
        let mut shown = true;
        let mut layer = match self.good.as_mut() {
            None => Layer::none(&self.cfg),
            Some(g) => {
                let age = g.age_s;
                let (cfg, mosaic) = (&self.cfg, &g.mosaic);
                match g.cut.get_or_insert_with(|| cut(mosaic, cfg)) {
                    Ok(c) => Layer::from_cut(cfg, c, g.valid_s, age),
                    Err(_) => {
                        shown = false;
                        Layer::not_shown(cfg, g.valid_s, age)
                    }
                }
            }
        };
        let trouble = Trouble::ALL
            .into_iter()
            .find(|t| self.troubles & (1 << (*t as u8)) != 0);
        let standing = match (trouble, self.last_error.as_deref()) {
            (Some(t), _) => Some((t.reason(), true)),
            (None, Some(reason)) => Some((reason, false)),
            (None, None) => None,
        };
        if let Some((reason, trouble)) = standing {
            layer.refused = true;
            // The reason stands in the place of the age line while the held file is drawn; a stale
            // one says it is stale, which is the nearer condition. What the view has to say stays.
            if layer.freshness != Freshness::Stale {
                let tail = match (shown, layer.outside) {
                    (false, _) => {
                        format!("; {}", notice::not_shown_text(layer.age_s.unwrap_or(0)))
                    }
                    (true, true) => format!("; {}", notice::no_coverage_text()),
                    (true, false) => notice::with_block("", layer.factor),
                };
                layer.text = notice::standing_text(reason, layer.age_s, trouble, &tail);
            }
        }
        layer
    }
}
