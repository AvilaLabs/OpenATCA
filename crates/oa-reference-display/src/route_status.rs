//! What the status strip says of the newest route check, as names, and the one way a strip line of
//! aircraft is written (row w2-73, step 1b). The engine states the names; the display fits them to
//! its row. Class: shell.

/// The most aircraft a status line names before it counts the rest.
pub const NAMES_SHOWN: usize = 3;

/// What the status strip says of the newest cutoff, as names; the line is fitted to its width when
/// it is drawn ([`RouteStatus::lines`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteStatus {
    /// The aircraft with an alert raised, longest raised first, then by address.
    pub raised: Vec<String>,
    /// The aircraft whose alert ended on this cutoff because its route changed.
    pub changed: Vec<String>,
    /// Flights with an unjudged update that the cap put off.
    pub put_off: u32,
}

/// `prefix`, up to [`NAMES_SHOWN`] of `names` and `+n` for the rest, then `suffix`, with as many
/// whole names as fit in `room` characters (none, if need be). A name is never cut.
pub fn fit_names(prefix: &str, names: &[String], suffix: &str, room: usize) -> String {
    // Most names first, one fewer each time; with none shown the line is given as it is.
    for shown in (1..=names.len().min(NAMES_SHOWN)).rev() {
        let text = names_line(prefix, names, shown, suffix);
        if text.len() <= room {
            return text;
        }
    }
    names_line(prefix, names, 0, suffix)
}

/// `prefix`, the first `shown` of `names` and `+n` for the rest, then `suffix`. The one way a
/// strip line of aircraft is written (`ALT`, `RTE`, `RTE ENDED`).
pub fn names_line(prefix: &str, names: &[String], shown: usize, suffix: &str) -> String {
    let shown = shown.min(names.len());
    let mut text = String::from(prefix);
    for name in names.iter().take(shown) {
        text.push(' ');
        text.push_str(name);
    }
    let rest = names.len() - shown;
    if rest > 0 {
        text.push_str(&format!(" +{rest}"));
    }
    text.push_str(suffix);
    text
}

impl RouteStatus {
    /// The strip lines, none when there is nothing to say, each at most `room` characters when a
    /// line can be made that short: the aircraft with an alert (`RTE UAL12 AAL345 DAL8 +2`), the
    /// alerts that ended on a route change (`RTE ENDED UAL12 ROUTE CHANGED`, for one cutoff), and
    /// the flights put off (`ROUTE CHECK 40 PUT OFF`).
    pub fn lines(&self, room: usize) -> Vec<String> {
        self.lines_with(&[], room)
    }

    /// As [`RouteStatus::lines`], with the line of the aircraft that have a level bust alert
    /// (`ALT UAL12 AAL345 +1`, OA-DSP-118) before the route lines. It is made by the same
    /// helper and the same priority: the put-off count whole, then the alerts, then the ended line.
    pub fn lines_with(&self, alt: &[String], room: usize) -> Vec<String> {
        let put = (self.put_off > 0).then(|| format!("ROUTE CHECK {} PUT OFF", self.put_off));
        let reserve = |line: &Option<String>| line.as_ref().map_or(0, |l| l.len() + 3);
        let put_room = room.saturating_sub(reserve(&put));
        let least =
            |tag: &str, names: &[String]| (!names.is_empty()).then(|| fit_names(tag, names, "", 0));
        let rte_least = least("RTE", &self.raised);
        // The alerts first: they get what is left after the put-off count and the shortest the
        // other lines can be; the ended line then takes what the alerts leave.
        let ended_least = (!self.changed.is_empty())
            .then(|| fit_names("RTE ENDED", &self.changed, " ROUTE CHANGED", 0));
        let alt_line = (!alt.is_empty()).then(|| {
            fit_names(
                "ALT",
                alt,
                "",
                put_room
                    .saturating_sub(reserve(&rte_least))
                    .saturating_sub(reserve(&ended_least)),
            )
        });
        let raised = (!self.raised.is_empty()).then(|| {
            fit_names(
                "RTE",
                &self.raised,
                "",
                put_room
                    .saturating_sub(reserve(&alt_line))
                    .saturating_sub(reserve(&ended_least)),
            )
        });
        let ended = (!self.changed.is_empty()).then(|| {
            fit_names(
                "RTE ENDED",
                &self.changed,
                " ROUTE CHANGED",
                put_room
                    .saturating_sub(reserve(&alt_line))
                    .saturating_sub(reserve(&raised)),
            )
        });
        [alt_line, raised, ended, put]
            .into_iter()
            .flatten()
            .collect()
    }
}
