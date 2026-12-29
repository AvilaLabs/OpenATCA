//! Which system is the source of each sector in a switch-over session (OA-MIG-503): legacy or this
//! one. Such a session starts with every sector on legacy, and `CUTOVER` and `ROLLBACK` move one.

use oa_audit_core::Action;
use oa_sector_plan::SectorId;

use super::{
    name_text, Applied, ChangeSummary, FlightFact, SectorConfig, SectorRequest, SectorSession,
    SectorState,
};

/// The system a sector is worked from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    Legacy,
    OpenAtca,
}

impl Source {
    /// The word for it in rows and lists.
    pub const fn text(self) -> &'static str {
        match self {
            Self::Legacy => "LEGACY",
            Self::OpenAtca => "OPENATCA",
        }
    }
}

impl SectorRequest {
    /// The record kind of the log input that carries the request.
    pub(crate) const fn log_kind(&self) -> u8 {
        match self {
            Self::Source { .. } | Self::Cutover => 64,
            Self::Legacy(_) | Self::LegacyRefused { .. } => 65,
            Self::Move { .. } | Self::Undo { .. } | Self::Scope { .. } | Self::Config { .. } => 26,
        }
    }

    /// The action its record states, which names the role it takes.
    pub(super) const fn action(&self) -> Action {
        match self {
            Self::Source {
                to: Source::OpenAtca,
                ..
            } => Action::MigrationFlip,
            Self::Source {
                to: Source::Legacy, ..
            } => Action::MigrationRollback,
            _ => Action::ControllerEntry,
        }
    }

    /// Taken at its input with no record: the picture's own setting and what the run was given.
    pub(crate) const fn is_setting(&self) -> bool {
        matches!(
            self,
            Self::Scope { .. }
                | Self::Config { .. }
                | Self::Cutover
                | Self::Legacy(_)
                | Self::LegacyRefused { .. }
        )
    }

    /// A return to legacy, which nothing but the role refuses.
    pub(crate) const fn is_rollback(&self) -> bool {
        matches!(
            self,
            Self::Source {
                to: Source::Legacy,
                ..
            }
        )
    }

    /// For a rollback, what the controller is told when its record is lost: it takes effect at its
    /// input whatever the disk does.
    pub(crate) fn at_once(&self) -> Option<String> {
        match self {
            Self::Source {
                sector,
                to: Source::Legacy,
                ..
            } => Some(format!(
                "ROLLBACK {} TAKEN EFFECT, {}",
                name_text(sector),
                crate::entry_held::NOT_RECORDED_TAKEN
            )),
            _ => None,
        }
    }
}

impl SectorSession {
    /// The source of `sector`; `None` in a session with no switch-over and for a sector the config
    /// does not have.
    pub fn source(&self, sector: &SectorId) -> Option<Source> {
        let openatca = self.state.openatca.as_ref()?;
        self.declared.contains(sector).then(|| {
            if openatca.contains(sector) {
                Source::OpenAtca
            } else {
                Source::Legacy
            }
        })
    }

    /// Takes a request that is a setting, with no record.
    pub(crate) fn take_setting(&mut self, request: &SectorRequest) -> Result<(), String> {
        match request {
            SectorRequest::Scope { position } => self.set_scope(*position),
            SectorRequest::Config { sha256 } => self.check_config(sha256),
            SectorRequest::Cutover => {
                self.state.openatca.get_or_insert_with(Vec::new);
                Ok(())
            }
            SectorRequest::Legacy(statement) => {
                if !self.declared.contains(&statement.sector) {
                    self.legacy.refused = self.legacy.refused.saturating_add(1);
                    let sector = name_text(&statement.sector);
                    return Err(format!(
                        "LEGACY STATEMENT OF {sector}, NOT A SECTOR IN THE CONFIG"
                    ));
                }
                self.legacy.take(statement);
                Ok(())
            }
            SectorRequest::LegacyRefused { why, line } => {
                self.legacy.refused = self.legacy.refused.saturating_add(1);
                Err(why.text(*line))
            }
            SectorRequest::Move { .. }
            | SectorRequest::Undo { .. }
            | SectorRequest::Source { .. } => Ok(()),
        }
    }

    /// Why legacy's statement refuses `request`: a cutover of a sector that is on legacy, which
    /// no comparison, an old one or one that differs stands against (OA-MIG-505).
    pub(super) fn stands_against(
        &self,
        request: &SectorRequest,
        facts: &[FlightFact],
        time_ns: i64,
    ) -> Option<String> {
        let SectorRequest::Source {
            sector,
            to: Source::OpenAtca,
            accept,
        } = request
        else {
            return None;
        };
        if self.source(sector) != Some(Source::Legacy) {
            return None;
        }
        self.legacy.stands_against(sector, facts, accept, time_ns)
    }

    /// Whether the session is a switch-over, which has a source for each sector.
    pub(crate) const fn switches_over(&self) -> bool {
        self.state.openatca.is_some()
    }

    /// The supervisor's position in a run started with `--cutover`, whose session logs the
    /// switch-over at its start.
    pub(crate) const fn supervisor(&self) -> Option<u32> {
        self.supervisor
    }
}

impl SectorConfig {
    /// The config of a switch-over run (`--cutover`): position number `supervisor` holds the
    /// configure role, from which the orders come.
    pub(crate) fn switching_over(mut self, supervisor: u32) -> Result<Self, String> {
        // A session has two positions at the least.
        let count = u32::try_from(self.positions.len())
            .unwrap_or(u32::MAX)
            .max(2);
        if !(1..=count).contains(&supervisor) {
            return Err(format!(
                "--cutover {supervisor}: the supervisor's position is a number from 1 to {count}"
            ));
        }
        self.cutover = Some(supervisor);
        Ok(self)
    }
}

/// Makes `to` the source of `sector`. A rollback of a sector that is on legacy already is taken as
/// any other; a cutover of one that is on this system already is refused.
pub(super) fn order(
    state: &mut SectorState,
    sector: SectorId,
    to: Source,
) -> Result<Applied, String> {
    let plan = &state.plan;
    let known = (0..plan.sector_count())
        .filter_map(|i| plan.assignment_at(i))
        .any(|a| a.sector == sector);
    let version = plan.version();
    let Some(openatca) = state.openatca.as_mut() else {
        return Err("this session was not started with --cutover".to_owned());
    };
    if !known {
        return Err(format!(
            "{} is not a sector in the sector config",
            name_text(&sector)
        ));
    }
    match (openatca.binary_search(&sector), to) {
        (Ok(_), Source::OpenAtca) => {
            return Err(format!("{} is on OPENATCA already", name_text(&sector)))
        }
        (Err(at), Source::OpenAtca) => openatca.insert(at, sector),
        (Ok(at), Source::Legacy) => {
            openatca.remove(at);
        }
        (Err(_), Source::Legacy) => {}
    }
    Ok(Applied {
        version_before: version,
        version_after: version,
        moved: Vec::new(),
        summary: ChangeSummary::default(),
    })
}
