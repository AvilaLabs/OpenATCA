//! The pass of a held command (OA-REG-116), whatever its family.

use super::*;

/// What one pass of a held command's family code came to, in the words the console shows.
// A7.2: cold enum, size guard waived; one per command.
pub(crate) enum HeldPass {
    /// The command took effect: the text after the row's label, and the receipt of a sign-in for
    /// the console that saves what the outgoing controller had set.
    Done(String, Option<crate::signin::SignInReceipt>),
    /// Pass 1 queued the command's record; nothing took effect.
    Queued,
    /// The command was refused: "REFUSED: " and the reason.
    Refused(String),
}

/// The text a refusal shows the controller.
fn refused_text(reason: &str) -> String {
    format!("REFUSED: {}", reason.to_ascii_uppercase())
}

/// Runs the family code of `command` in `mode`, whatever the family: the one place a pass is
/// dispatched. The row pass 1 queued comes back with it.
pub(crate) fn run_held(
    runtime: &mut RegionalRuntime,
    command: &commands::HeldCommand,
    mode: crate::entry_held::Mode,
) -> (HeldPass, Option<crate::entry_pending::Queued>) {
    match command {
        commands::HeldCommand::Alert(command) => {
            let named = command.request.emergency_id();
            let before = named.and_then(|id| regional_emergency_name(runtime, id));
            let (result, row) = regional_alert_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| {
                    let what = match command.request.of_emergency_mark() {
                        true => regional_emergency_words(runtime, receipt.id, before.as_deref()),
                        false => receipt.id.to_string(),
                    };
                    let text = format!("ACCEPTED {what} AUDIT {}", receipt.audit_sequence);
                    HeldPass::Done(text, None)
                },
            );
            (pass, row)
        }
        commands::HeldCommand::Hold(command) => {
            let (result, row) = regional_hold_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| {
                    let text = format!(
                        "ACCEPTED V{} AUDIT {}",
                        receipt.version, receipt.audit_sequence
                    );
                    HeldPass::Done(text, None)
                },
            );
            (pass, row)
        }
        commands::HeldCommand::Sector(command) => {
            let (result, row) = regional_sector_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| {
                    let text = format!(
                        "ACCEPTED V{} AUDIT {}",
                        receipt.version, receipt.audit_sequence
                    );
                    HeldPass::Done(text, None)
                },
            );
            (pass, row)
        }
        commands::HeldCommand::Sua(command) => {
            let (result, row) = regional_sua_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| HeldPass::Done(crate::sua::done_text(&receipt), None),
            );
            (pass, row)
        }
        commands::HeldCommand::Track(command) => {
            let (result, row) = regional_track_with(runtime, command, mode);
            let unit = u32::try_from(command.principal).unwrap_or(0);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| {
                    let text = crate::track_control::done_text(unit, command, &receipt);
                    HeldPass::Done(text, None)
                },
            );
            (pass, row)
        }
        commands::HeldCommand::View(command) => {
            let (result, row) = regional_view_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| HeldPass::Done(crate::liveview::done_text(&receipt), None),
            );
            (pass, row)
        }
        commands::HeldCommand::Neighbour(command) => {
            let (result, row) = regional_neighbour_with(runtime, command, mode);
            let pass = held_pass(result, String::as_str, |sequence| {
                HeldPass::Done(format!("SENT AUDIT {sequence}"), None)
            });
            (pass, row)
        }
        commands::HeldCommand::SignIn(command) => {
            let (result, row) = regional_signin_with(runtime, command, mode);
            let pass = held_pass(
                result,
                |refusal| &refusal.reason,
                |receipt| {
                    HeldPass::Done(crate::signin::done_text(command, &receipt), Some(receipt))
                },
            );
            (pass, row)
        }
    }
}

/// What a family's pass came to, in the words the console shows.
fn held_pass<R, F>(
    result: Result<crate::entry_held::Pass<R>, F>,
    reason: fn(&F) -> &str,
    done: impl FnOnce(R) -> HeldPass,
) -> HeldPass {
    match result {
        Ok(crate::entry_held::Pass::Done(receipt)) => done(receipt),
        Ok(crate::entry_held::Pass::Queued) => HeldPass::Queued,
        Err(refusal) => HeldPass::Refused(refused_text(reason(&refusal))),
    }
}
