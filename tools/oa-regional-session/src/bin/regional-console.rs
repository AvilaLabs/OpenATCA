#![forbid(unsafe_code)]
//! Dedicated single-thread operated recorded-session console. All timings remain explicit replay
//! cutoffs or input journal evidence; this is not a live surveillance or operational console.
//!
//! Program class: facility program (the console an operator works at, on a recorded session).

fn main() {
    // The allocator setting comes before anything of size is allocated (OA-REG-064).
    oa_malloc_tune::fix_large_block_threshold();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let result = oa_regional_session::operator::parse_args(&args).and_then(|options| {
        // `--scalar-sha256` puts the frame digests on the portable rounds, for evidence compared
        // against a run on the SHA extensions (OA-SHA-005). The digests are the same either way.
        if options.scalar_sha256 {
            oa_sha256_ni::force_scalar();
        }
        // The start line: which rounds hash the frames. The settings record carries it too.
        eprintln!(
            "oa-regional-console: sha-256 rounds {}",
            oa_sha256_ni::path().name()
        );
        let files = oa_regional_session::operator::ConsoleFiles {
            sector_config: options.sector_config.as_deref(),
            cutover: options.cutover,
            legacy: options.legacy.as_deref(),
            code_bank: options.code_bank.as_deref(),
            sua_file: options.sua_file.as_deref(),
            weather: options
                .weather
                .as_ref()
                .map(|(dir, setup)| (dir.as_path(), *setup)),
            acquisition_file: options.acquisition_file.as_deref(),
            terrain_volumes: options.terrain_volumes.as_deref(),
            controllers: options.controllers.as_deref(),
            no_sign_in: options.no_sign_in,
            preferences: options.preferences.as_deref(),
            power_status: options.power_status.as_deref(),
            scope: options.scope,
            training: options.training.as_deref(),
            neighbour: options.neighbour.as_ref(),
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
            } => oa_regional_session::operator::run_device_session(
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
