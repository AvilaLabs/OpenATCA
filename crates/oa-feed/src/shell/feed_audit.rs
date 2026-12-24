//! Who ran the feed, whether it was recorded and under what limits, and how it ended (OA-AUDIT-023):
//! two records on the chain that `--audit` names, or on the one beside the recording. The feed is
//! never held for them: what cannot be recorded is said on standard error, and the frames go on.

use crate::shell::cli::{Live, Source};
use oa_audit_log::offline::{chain_beside, plain, record_offline};
use oa_audit_log::shell::cut_torn_tail;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Runs `run` between the record of its start and that of its end, which has what `run` leaves in the
/// text it is given, or its error.
pub fn between_records(
    cfg: &Live,
    run: impl FnOnce(&mut String) -> Result<ExitCode, String>,
) -> Result<ExitCode, String> {
    let chain = chain_of(cfg).and_then(|chain| whole(&chain).map(|()| chain));
    let put = |what: &str, fields: &str| {
        let done = chain
            .clone()
            .and_then(|chain| record_offline(&chain, what, fields));
        if let Err(error) = done {
            eprintln!("oa-feed: {what} NOT AUDITED feed={}: {error}", cfg.feed);
        }
    };
    put(oa_audit_core::FEED_STARTED, &start_fields(cfg));
    let mut ended = String::new();
    let result = run(&mut ended);
    let reason = result.as_ref().err().unwrap_or(&ended);
    let fields = format!("feed\t{}\nreason\t{}\n", plain(&cfg.feed), plain(reason));
    put(oa_audit_core::FEED_ENDED, &fields);
    result
}

fn chain_of(cfg: &Live) -> Result<PathBuf, String> {
    match (&cfg.audit, &cfg.record) {
        (Some(chain), _) => Ok(chain.clone()),
        (None, Some(dir)) => chain_beside(dir),
        (None, None) => Err("nothing is recorded, and --audit FILE names no chain".to_owned()),
    }
}

/// Cuts off a last record that a crash cut short, kept beside the chain: a feed is started again
/// after a crash by whatever watches it, and has nobody to do that by hand.
fn whole(chain: &Path) -> Result<(), String> {
    use oa_audit_log::shell::LogError;
    match oa_audit_log::shell::chain_end(chain) {
        Ok(end) if end.torn_bytes > 0 => cut_torn_tail(chain)
            .map(|_| ())
            .map_err(|error| format!("{}: {error:?}", chain.display())),
        Ok(_) => Ok(()),
        Err(LogError::Io(error)) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(format!("{}: {error:?}", chain.display())),
    }
}

fn start_fields(cfg: &Live) -> String {
    let yes = |on: bool| if on { "yes" } else { "no" };
    let source = match &cfg.source {
        Source::Stdin => "standard input".to_owned(),
        Source::Bridge { env, .. } => format!("bridge, {}", plain(&env.to_string_lossy())),
    };
    let mut fields = format!("feed\t{}\nsource\t{source}\n", plain(&cfg.feed));
    let Some(dir) = &cfg.record else {
        fields.push_str("recording\tNOT RECORDED\n");
        return fields;
    };
    let kept = cfg.retention.as_ref().map_or_else(
        || "no time is set".to_owned(),
        |policy| {
            format!(
                "{} seconds, at a peak of {} bytes an hour from {}",
                policy.retention_secs,
                policy.measured_peak_bytes_per_hour,
                plain(&policy.measurement_source)
            )
        },
    );
    fields.push_str(&format!(
        "recording\t{}\nraw\t{}\nsynced_segments\t{}\nstops_when_recording_fails\t{}\nmax_bytes\t{}\nrotate_bytes\t{}\nkept_for\t{kept}\n",
        plain(&dir.to_string_lossy()),
        yes(cfg.record_raw),
        yes(cfg.sync_closed_segments),
        yes(cfg.stop_on_recording_failure),
        cfg.max_bytes,
        cfg.rotate_bytes
    ));
    fields
}
