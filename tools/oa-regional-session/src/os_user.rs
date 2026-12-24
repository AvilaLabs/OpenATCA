//! Which user of the operating system started this process, as the system says it (OA-AUDIT-019).
//!
//! It is read from the process's own files in `/proc`, never from `USER`, `LOGNAME` or another
//! variable, which whoever starts the program can set. It is a number of the machine's and not a
//! controller's name.

use crate::scale_resident::proc_self_text;

/// The login id the system gives a process that no login started.
const LOGIN_UNSET: u32 = u32::MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Login {
    User(u32),
    NotSet,
    NotKnown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OsUser {
    /// The real and the effective user id.
    ids: Option<(u32, u32)>,
    /// Who logged in: it stays through `su` and `sudo`, where the user id does not.
    login: Login,
}

impl OsUser {
    /// The user of this process.
    pub(crate) fn of_this_process() -> Self {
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
    pub(crate) fn principal(self) -> u64 {
        self.ids
            .map_or(oa_audit_core::CONSOLE_PRINCIPAL, |(real, _)| {
                oa_audit_core::os_user_principal(real)
            })
    }

    /// The fields of the start that say who it was.
    pub(crate) fn fields(self) -> String {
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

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
}
