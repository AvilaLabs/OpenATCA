#![forbid(unsafe_code)]
//! Dedicated single-thread operated recorded-session console. All timings remain explicit replay
//! cutoffs or input journal evidence; this is not a live surveillance or operational console.

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    // `--scalar-sha256` puts the frame digests on the portable rounds, for evidence compared
    // against a run on the SHA extensions (OA-SHA-005). The digests are the same either way.
    let scalar = args.iter().any(|arg| arg == "--scalar-sha256");
    args.retain(|arg| arg != "--scalar-sha256");
    if scalar {
        oa_sha256_ni::force_scalar();
    }
    // The start line: which rounds hash the frames. Standard error only, so no logged byte or
    // digest depends on it.
    eprintln!(
        "oa-regional-console: sha-256 rounds {}",
        oa_sha256_ni::path().name()
    );
    let result = oa_regional_session::operator::parse_args(&args).and_then(|options| {
        let files = oa_regional_session::operator::ConsoleFiles {
            sector_config: options.sector_config.as_deref(),
            code_bank: options.code_bank.as_deref(),
            sua_file: options.sua_file.as_deref(),
            controllers: options.controllers.as_deref(),
            preferences: options.preferences.as_deref(),
            scope: options.scope,
        };
        match options.mode {
            oa_regional_session::operator::ConsoleMode::Script(script) => {
                oa_regional_session::operator::run_script_session_with_files(
                    &options.input,
                    &options.output,
                    &options.model,
                    &script,
                    options.input_log.as_deref(),
                    options.holds,
                    &files,
                )
            }
            oa_regional_session::operator::ConsoleMode::Replay { log, check } => {
                oa_regional_session::operator::replay_input_log_with_files(
                    &log,
                    &options.model,
                    check.as_deref(),
                    options.holds,
                    &files,
                )
                .map(|lines| println!("{lines}"))
            }
            oa_regional_session::operator::ConsoleMode::Device {
                drm,
                tty,
                connector,
                input_device,
                idle_limit_seconds,
            } => oa_regional_session::operator::run_device_session_with_files(
                &options.input,
                &options.output,
                &options.model,
                &oa_regional_session::operator::NativeConsoleConfig {
                    drm: &drm,
                    tty: &tty,
                    connector,
                    input_device: &input_device,
                    idle_limit_seconds,
                },
                options.input_log.as_deref(),
                options.holds,
                &files,
            ),
        }
    });
    if let Err(error) = result {
        eprintln!("oa-regional-console: {error}");
        std::process::exit(2);
    }
}
