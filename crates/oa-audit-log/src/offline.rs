//! The record of an offline program (OA-AUDIT-022): what it made, on a chain beside what it made, and
//! which user of the operating system ran it (OA-AUDIT-019).
//!
//! The user is read from the process's own files in `/proc`, never from `USER`, `LOGNAME` or another
//! variable, which whoever starts the program can set. It is a number of the machine's and not a
//! controller's name.

use crate::shell::{append, chain_end, cut_torn_tail, LogError};
use oa_audit_core::{details, genesis, target, Action, Checkpoint, Event, Role};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// The login id the system gives a process that no login started.
const LOGIN_UNSET: u32 = u32::MAX;

/// The longest text of a name or a path that [`plain`] keeps.
const PLAIN_MAX: usize = 300;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Login {
    User(u32),
    NotSet,
    NotKnown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OsUser {
    /// The real and the effective user id.
    ids: Option<(u32, u32)>,
    /// Who logged in: it stays through `su` and `sudo`, where the user id does not.
    login: Login,
}

impl OsUser {
    /// The user of this process.
    pub fn of_this_process() -> Self {
        Self::from_text(
            proc_self_text("status").as_deref(),
            proc_self_text("loginuid").as_deref(),
        )
    }

    /// From the text of `/proc/self/status` and of `/proc/self/loginuid`. A system without them
    /// says nothing.
    fn from_text(status: Option<&str>, loginuid: Option<&str>) -> Self {
        let line = status.and_then(|text| text.lines().find_map(|line| line.strip_prefix("Uid:")));
        let mut ids = line.unwrap_or("").split_whitespace().map(str::parse);
        let ids = match (ids.next(), ids.next()) {
            (Some(Ok(real)), Some(Ok(effective))) => Some((real, effective)),
            _ => None,
        };
        let login = match loginuid.map(|text| text.trim().parse()) {
            Some(Ok(LOGIN_UNSET)) => Login::NotSet,
            Some(Ok(id)) => Login::User(id),
            _ => Login::NotKnown,
        };
        Self { ids, login }
    }

    /// The principal of the start: the real user, or the program itself where that is not known.
    pub fn principal(self) -> u64 {
        self.ids
            .map_or(oa_audit_core::CONSOLE_PRINCIPAL, |(real, _)| {
                oa_audit_core::os_user_principal(real)
            })
    }

    /// The fields of the start that say who it was.
    pub fn fields(self) -> String {
        let user = |id: u32| format!("operating system user {id}");
        let started = match self.ids {
            Some((real, effective)) if real == effective => user(real),
            Some((real, effective)) => format!("{}, effective user {effective}", user(real)),
            None => "not known, the operating system did not say".to_owned(),
        };
        let login = match self.login {
            Login::User(id) => user(id),
            Login::NotSet => "not set".to_owned(),
            Login::NotKnown => "not known, the operating system did not say".to_owned(),
        };
        format!("started_by\t{started}\nlogin\t{login}\n")
    }
}

/// The text of one file of `/proc/self`, `None` where it is unreadable.
fn proc_self_text(name: &str) -> Option<String> {
    // seal-allow: a /proc file that says whose process this is; never an input
    std::fs::read_to_string(format!("/proc/self/{name}")).ok()
}

/// The chain beside the file or the directory `made`, and never in it.
pub fn chain_beside(made: &Path) -> Result<PathBuf, String> {
    let mut name = made
        .file_name()
        .ok_or_else(|| format!("{}: give the path by its name", made.display()))?
        .to_owned();
    name.push(".audit");
    Ok(made.with_file_name(name))
}

/// Cuts off a last record of the chain at `path` that a crash cut short, kept beside the chain, for a
/// program that has nobody to do it by hand. A chain that is broken is an error and is left as it is.
pub fn mend(path: &Path) -> Result<(), String> {
    let failed = |error: LogError| format!("{}: {error:?}", path.display());
    match chain_end(path) {
        Ok(end) if end.torn_bytes > 0 => cut_torn_tail(path).map(|_| ()).map_err(failed),
        Ok(_) => Ok(()),
        Err(LogError::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(failed(error)),
    }
}

/// Records `what` with its `fields` on the chain at `path` and then does it. When it fails, a second
/// record says so of the first.
pub fn record_then<T>(
    path: &Path,
    what: &str,
    fields: &str,
    make: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let first = record_offline(path, what, fields)?.count;
    make().map_err(|error| {
        let fields = format!("of_record\t{first}\nreason\t{}\n", plain(&error));
        match record_offline(path, oa_audit_core::NOT_DONE, &fields) {
            Ok(_) => error,
            Err(lost) => format!("{error}; and {lost}"),
        }
    })
}

/// `text` as one field of a record: printable ASCII with no tab or line end, and cut when long.
pub fn plain(text: &str) -> String {
    let printable = |c: char| {
        if c == ' ' || c.is_ascii_graphic() {
            c
        } else {
            '?'
        }
    };
    text.chars().take(PLAIN_MAX).map(printable).collect()
}

/// Puts what an offline program did, `what` with its `fields` (one `name<TAB>value` line each), on
/// the chain at `path`, on disk when this returns. A chain that is there is read whole and goes on;
/// one that is broken or cut short is refused and left as it is.
pub fn record_offline(path: &Path, what: &str, fields: &str) -> Result<Checkpoint, String> {
    let failed = |error: String| {
        format!(
            "the audit record could not be made in {}: {error}",
            path.display()
        )
    };
    let after = match chain_end(path) {
        Ok(end) if end.torn_bytes > 0 => {
            return Err(failed("its last record is cut short".to_owned()));
        }
        Ok(end) => end.verified.checkpoint,
        Err(LogError::Io(error)) if error.kind() == ErrorKind::NotFound => genesis(),
        Err(error) => return Err(failed(format!("{error:?}"))),
    };
    let event = offline_event(what, fields).map_err(failed)?;
    append(path, after, event).map_err(|error| failed(format!("{error:?}")))
}

fn offline_event(what: &str, fields: &str) -> Result<Event, String> {
    let bad = |error: oa_audit_core::AuditError| format!("{error:?}");
    let user = OsUser::of_this_process();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| "the clock is before 1970")?;
    let (target, target_len) = target(what.as_bytes()).map_err(bad)?;
    let said = format!("OFFLINE-TOOL-V1\n{}{fields}", user.fields());
    let (details, details_len) = details(said.as_bytes()).map_err(bad)?;
    Ok(Event {
        principal: user.principal(),
        role: Role::Operate,
        action: Action::OfflineTool,
        target,
        target_len,
        time_ns: u64::try_from(now.as_nanos()).map_err(|_| "the clock is out of range")?,
        details,
        details_len,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;
    use oa_audit_core::{os_user_principal, CONSOLE_PRINCIPAL};

    const STATUS: &str = "Name:\toa\nUmask:\t0022\nUid:\t1000\t0\t0\t0\nGid:\t100\t100\t100\t100\n";
    const NOT_KNOWN: &str = "not known, the operating system did not say";

    // Derivation: the `Uid:` line gives the real, effective, saved and file system ids in that order,
    // and 4294967295 is the login id of a process no login started. What is missing or is no number
    // is not known, and then the principal is the program and no user is made up.
    // REQ: OA-AUDIT-019
    #[test]
    fn the_user_is_read_from_the_text_the_system_gives_and_what_is_missing_is_said() {
        for (status, login, principal, started, logged_in) in [
            (
                Some(STATUS),
                Some("1001\n"),
                os_user_principal(1000),
                "operating system user 1000, effective user 0",
                "operating system user 1001",
            ),
            (
                Some("Uid:\t0\t0\t0\t0\n"),
                Some("4294967295"),
                os_user_principal(0),
                "operating system user 0",
                "not set",
            ),
            (None, None, CONSOLE_PRINCIPAL, NOT_KNOWN, NOT_KNOWN),
            (
                Some("Uid:\tme\t0\n"),
                Some(""),
                CONSOLE_PRINCIPAL,
                NOT_KNOWN,
                NOT_KNOWN,
            ),
        ] {
            let user = OsUser::from_text(status, login);
            assert_eq!(user.principal(), principal);
            assert_eq!(
                user.fields(),
                format!("started_by\t{started}\nlogin\t{logged_in}\n")
            );
        }
    }

    // Derivation: two runs leave two records on one chain, each naming the user of this process. A
    // chain that ends inside its last record is not written to.
    // REQ: OA-AUDIT-022
    #[test]
    fn each_run_adds_a_record_to_the_chain_and_a_chain_cut_short_is_left_as_it_is() {
        let path = std::env::temp_dir().join(format!("oa-offline-{}", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let first = record_offline(&path, "CLIP MADE", "part\ta\n").unwrap();
        let second = record_offline(&path, "NOT DONE", "").unwrap();
        assert_eq!((first.count, second.count), (1, 2));
        let mut sessions = crate::sessions::Sessions::default();
        crate::shell::read_records(&path, second, &mut |record| {
            assert_eq!(
                record.event.principal,
                OsUser::of_this_process().principal()
            );
            sessions.push(&record);
        })
        .unwrap();
        let lines = sessions.lines();
        assert!(lines[0].starts_with("offline\t1\tCLIP MADE\t"), "{lines:?}");
        assert!(lines[0].ends_with("\tpart=a"), "{lines:?}");
        assert!(lines[1].starts_with("offline\t2\tNOT DONE\t"), "{lines:?}");
        assert_eq!(lines.len(), 2);

        let mut bytes = oa_sealed::read(&path).unwrap();
        bytes.pop();
        std::fs::write(&path, &bytes).unwrap();
        let refused = record_offline(&path, "CLIP MADE", "").unwrap_err();
        assert!(refused.contains("cut short"), "{refused}");
        assert_eq!(oa_sealed::read(&path).unwrap(), bytes);
        std::fs::remove_file(&path).unwrap();
    }

    // REQ: OA-AUDIT-022
    #[test]
    fn a_name_in_a_record_cannot_add_a_field_or_a_line() {
        assert_eq!(plain("a\tb\nc\u{e9}"), "a?b?c?");
        assert_eq!(plain(&"x".repeat(PLAIN_MAX + 1)).len(), PLAIN_MAX);
        for beside in ["a/b", "a/b/"] {
            assert_eq!(
                chain_beside(Path::new(beside)).unwrap(),
                Path::new("a/b.audit")
            );
        }
        assert!(chain_beside(Path::new("a/..")).is_err());
    }
}
