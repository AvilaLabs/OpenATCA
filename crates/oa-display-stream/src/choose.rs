//! The rule of a display that hears two engines (OA-DIF-065, `docs/interface/STREAM.md` section 7): which
//! frame it takes, which engine its entries go to and what it states. It is pure. It is told what came
//! and when, by the display's own clock, and reads no clock and no stream.

/// What the display states while two engines serve in one term (message 905).
pub const TWO_SERVE: &str = "TWO ENGINES SERVE - REPORT TO TECHNICIAN";
/// What the display states after an order past the rule of two machines (message 906), with the time of
/// the order for `{time}`.
pub const SERVED_BY_ORDER: &str = "SERVED BY ORDER {time}Z: CHECK ENTRIES MADE BEFORE IT";

/// The bits of a term that count within its generation (`docs/interface/STREAM.md` section 7).
const WITHIN: u32 = 24;

/// The generation of `term`: 0 before any order, and higher after each.
pub fn generation(term: u64) -> u64 {
    term >> WITHIN
}

/// [`SERVED_BY_ORDER`] for the order that began the generation of `term`; empty before any order.
pub fn served_by_order(term: u64) -> String {
    let of = generation(term);
    if of == 0 {
        return String::new();
    }
    // The generation is twice the time of the order in seconds since 1970, plus the engine's bit.
    let day = of / 2 % 86_400;
    let time = format!("{:02}:{:02}:{:02}", day / 3_600, day / 60 % 60, day % 60);
    SERVED_BY_ORDER.replace("{time}", &time)
}

const MS: u64 = 1_000_000;
/// How often a beat is sent to each engine.
pub const BEAT_NS: u64 = 500 * MS;
/// The oldest beat whose counter a frame may carry.
pub const OPEN_NS: u64 = 2_000 * MS;
/// How long a display just started waits for both engines to say their standing.
pub const START_NS: u64 = 1_000 * MS;
/// How long an engine has to be down before it counts no more as one of two that serve.
pub const GONE_NS: u64 = 5_000 * MS;
/// The beats a display has open for one engine: 4 s of them.
const BEATS: usize = 8;

/// Why a frame is not taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Not {
    /// The display has only just started, and not both engines have said their standing.
    Start,
    /// Its term is under the highest the display has heard.
    Term,
    /// The counter it carries was sent too long ago, or never.
    Counter,
    /// The display keeps the other engine.
    Other,
}

#[derive(Clone, Copy, Default)]
struct Engine {
    up: bool,
    down_since: u64,
    /// The term and whether it serves, as said on this connection.
    standing: Option<(u64, bool)>,
    /// It has said a standing on some connection.
    spoke: bool,
    /// The last beats of this connection, each its counter and when it was sent; a counter of 0 is none.
    beats: [(u64, u64); BEATS],
    newest: usize,
}

/// What a display knows of its engines. Engine `0` or `1` is the one at its first or second path.
pub struct Choice {
    engines: [Engine; 2],
    paths: usize,
    started: u64,
    heard: u64,
    counter: u64,
    kept: Option<usize>,
    /// The term in which two serve.
    two: Option<u64>,
}

impl Choice {
    /// A display started at `now_ns` with one path or two.
    pub fn new(paths: usize, now_ns: u64) -> Self {
        Self {
            engines: Default::default(),
            paths,
            started: now_ns,
            heard: 0,
            counter: 0,
            kept: None,
            two: None,
        }
    }

    /// There is a connection to engine `i`.
    pub fn up(&mut self, i: usize) {
        if let Some(engine) = self.engines.get_mut(i) {
            *engine = Engine {
                up: true,
                spoke: engine.spoke,
                ..Engine::default()
            };
        }
    }

    /// The connection to engine `i` has ended, or a try found no engine.
    pub fn down(&mut self, i: usize, now_ns: u64) {
        let Some(engine) = self.engines.get_mut(i).filter(|engine| engine.up) else {
            return;
        };
        engine.up = false;
        engine.down_since = now_ns;
        engine.standing = None;
        engine.beats = Default::default();
    }

    /// The beat to send engine `i` now, when one is due: its counter and the highest term heard.
    pub fn beat(&mut self, i: usize, now_ns: u64) -> Option<(u64, u64)> {
        let engine = self.engines.get_mut(i).filter(|engine| engine.up)?;
        let &(counter, sent) = engine.beats.get(engine.newest)?;
        if counter != 0 && now_ns.saturating_sub(sent) < BEAT_NS {
            return None;
        }
        self.counter += 1;
        engine.newest = (engine.newest + 1) % BEATS;
        *engine.beats.get_mut(engine.newest)? = (self.counter, now_ns);
        Some((self.counter, self.heard))
    }

    /// Engine `i` says its term and whether it serves.
    pub fn standing(&mut self, i: usize, term: u64, serves: bool, now_ns: u64) {
        self.heard = self.heard.max(term);
        if let Some(engine) = self.engines.get_mut(i) {
            engine.standing = Some((term, serves));
            engine.spoke = true;
        }
        self.settle(now_ns);
    }

    /// A frame of engine `i` in `term`, with the counter it carries; none for the newest frame an engine
    /// gives as it connects, whose age is said with it. Taking it makes `i` the engine the display keeps.
    pub fn frame(
        &mut self,
        i: usize,
        term: u64,
        counter: Option<u64>,
        now_ns: u64,
    ) -> Result<(), Not> {
        self.heard = self.heard.max(term);
        let spoke = self.engines.iter().all(|engine| engine.spoke);
        if self.paths > 1 && !spoke && now_ns.saturating_sub(self.started) < START_NS {
            return Err(Not::Start);
        }
        if term < self.heard {
            return Err(Not::Term);
        }
        let engine = self.engines.get(i).ok_or(Not::Other)?;
        let open = |&(sent_counter, sent): &(u64, u64), counter: u64| {
            counter != 0 && sent_counter == counter && now_ns.saturating_sub(sent) <= OPEN_NS
        };
        if counter.is_some_and(|counter| !engine.beats.iter().any(|beat| open(beat, counter))) {
            return Err(Not::Counter);
        }
        if self.kept.is_some_and(|k| k != i && self.current(k)) {
            return Err(Not::Other);
        }
        self.kept = Some(i);
        Ok(())
    }

    /// The highest term heard from any engine.
    pub fn highest_term(&self) -> u64 {
        self.heard
    }

    /// The engine whose frames the display takes.
    pub fn kept(&self) -> Option<usize> {
        self.kept
    }

    /// The engine entries go to: the one whose frames are taken, while it is there, serves in the highest
    /// term and is the only one that does.
    pub fn entries(&mut self, now_ns: u64) -> Option<usize> {
        if self.two(now_ns) {
            return None;
        }
        self.kept.filter(|&k| self.current(k))
    }

    /// Whether two engines serve in one term, which the display states.
    pub fn two(&mut self, now_ns: u64) -> bool {
        self.settle(now_ns);
        self.two.is_some()
    }

    /// Whether engine `i` is there and serves in the highest term heard.
    fn current(&self, i: usize) -> bool {
        self.engines
            .get(i)
            .is_some_and(|engine| engine.up && engine.standing == Some((self.heard, true)))
    }

    /// Two that serve in one term stay so until one says that it does not serve, goes to a higher term or
    /// has been down for [`GONE_NS`].
    fn settle(&mut self, now_ns: u64) {
        if let Some(term) = self.two {
            let ended = self.engines.iter().any(|engine| {
                let stepped = engine
                    .standing
                    .is_some_and(|(now, serves)| !serves || now > term);
                stepped || (!engine.up && now_ns.saturating_sub(engine.down_since) >= GONE_NS)
            });
            if ended {
                self.two = None;
            }
        }
        let [a, b] = &self.engines;
        if let (Some((term, true)), Some(other)) = (a.standing, b.standing) {
            if other == (term, true) {
                self.two = Some(term);
            }
        }
    }
}

#[cfg(test)]
#[path = "choose_tests.rs"]
mod tests;
