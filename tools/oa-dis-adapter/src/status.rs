//! The words of the adapter's statuses (kind 23). Each has its row in `docs/operations/messages.toml`
//! and the number below; a test holds the two the same.

/// The main system is lost and the picture is the backup's (`dif::STATUS_BACKUP_TRACKING`, subject 0).
pub const BACKUP_TRACKING: &str = "BACKUP TRACKING - MAIN SYSTEM LOST - REPORT TO TECHNICIAN";
/// Message number of [`BACKUP_TRACKING`].
pub const BACKUP_TRACKING_MSG: u16 = 645;

/// What the backup's picture holds (subject 1).
pub const BACKUP_PROVIDES: &str = "BACKUP PROVIDES TRACKS AND CONFLICT ALERT ONLY";
/// Message number of [`BACKUP_PROVIDES`].
pub const BACKUP_PROVIDES_MSG: u16 = 646;

/// The backup's own conflict alert work was incomplete in the cycle (subject 2).
pub const BACKUP_ALERT_INCOMPLETE: &str = "BACKUP CONFLICT ALERT INCOMPLETE - REPORT TO TECHNICIAN";
/// Message number of [`BACKUP_ALERT_INCOMPLETE`].
pub const BACKUP_ALERT_INCOMPLETE_MSG: u16 = 647;
