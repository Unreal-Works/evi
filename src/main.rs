mod aliases;
mod assets;
mod cache;
mod cli;
mod commands;
mod config;
mod diagnostics;
mod exclude;
mod launch;
mod launcher;
mod lock;
mod lsp;
mod parallel;
mod plugins;
mod rbx;
mod rojo_bridge;
mod rustudio;
mod rustudio_web;
mod schema;
mod studio;
mod testing;
mod tools;

use std::io::{self, IsTerminal, Write};
use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use tracing_subscriber::EnvFilter;

use crate::cli::{Cli, Command, RbxAction, ToolName};
use crate::config::EviConfig;

/// Luau gets its memory from here too, see native/allocator.cpp.
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[tokio::main]
async fn main() -> ExitCode {
    // Parsing ends the program for `evi` alone and for `evi help`.
    let launcher = launcher::refresh();
    let cli = cli::parse();
    let use_stderr = matches!(
        cli.command,
        Command::Lsp { .. }
            | Command::Tool {
                name: ToolName::LuauLsp,
                ..
            }
    );
    init_tracing(cli.verbose, use_stderr);
    if let Err(err) = launcher {
        tracing::debug!("couldn't update the launcher for editors: {err:#}");
    }

    match run(cli).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            if let Some(exit) = err.downcast_ref::<tools::ToolExitError>() {
                tracing::debug!(
                    tool = exit.tool,
                    code = exit.code,
                    "tool exited with non-zero status"
                );
                return exit.exit_code();
            }
            tracing::error!("{err:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run(cli: Cli) -> Result<()> {
    let (config, loaded_from) = EviConfig::load(cli.config.as_deref())?;
    if let Some(path) = &loaded_from {
        tracing::debug!(path = %path.display(), "loaded configuration");
    }

    prepare_module(&cli.command, &config, loaded_from.as_deref())?;

    match cli.command {
        Command::Init { force, minimal } => commands::init(force, minimal),
        Command::Dev {
            port,
            no_syncback,
            open,
            no_open,
        } => {
            let open_override = if open {
                Some(true)
            } else if no_open {
                Some(false)
            } else {
                None
            };
            commands::dev(
                &config,
                loaded_from.as_deref(),
                port,
                no_syncback,
                open_override,
            )
            .await
        }
        Command::Build {
            project,
            output,
            local,
            args,
        } => {
            let (project, output) = (project.as_deref(), output.as_deref());
            if local {
                commands::build(&config, project, output, &args)
            } else {
                rbx::module::warn_about_missing_ids(&config)?;
                rbx::module::with_uploaded_values(&config, &config, || {
                    commands::build_for_players(&config, project, output, &args)
                })
            }
        }
        Command::Run {
            script,
            client,
            place,
            project,
            timeout,
            render,
        } => commands::run(
            &config,
            commands::RunArgs {
                script,
                client,
                place,
                project,
                timeout,
                render,
                verbose: cli.verbose,
            },
        ),
        Command::Test {
            filters,
            test_name_pattern,
            coverage,
            no_coverage,
            coverage_directory,
            coverage_reporters,
            update_snapshot,
            ci,
            pass_with_no_tests,
            jest,
            run_scripts,
            player,
            no_player,
            project,
            timeout,
            script_timeout,
            workers,
            simulated_fps,
        } => {
            let mut config = config;
            let settings = &mut config.test;
            settings.coverage.enabled = (settings.coverage.enabled || coverage) && !no_coverage;
            if let Some(directory) = coverage_directory {
                settings.coverage.directory = directory;
            }
            if !coverage_reporters.is_empty() {
                settings.coverage.reporters = coverage_reporters;
            }
            if jest.is_some() {
                settings.jest = jest;
            }
            settings.run_scripts |= run_scripts;
            if player || no_player {
                settings.player = Some(player);
            }
            settings.timeout = timeout.unwrap_or(settings.timeout);
            settings.script_timeout = script_timeout.unwrap_or(settings.script_timeout);
            if workers.is_some() {
                settings.workers = workers;
            }
            if simulated_fps.is_some() {
                settings.simulated_fps = simulated_fps;
            }
            testing::run(
                &config,
                &testing::TestArgs {
                    filters,
                    test_name_pattern,
                    update_snapshot,
                    ci: ci || std::env::var_os("CI").is_some_and(|ci| !ci.is_empty()),
                    pass_with_no_tests,
                    project,
                    verbose: cli.verbose,
                },
            )
        }
        Command::Check { fix } => commands::check(&config, fix),
        Command::Fmt { check, args } => commands::fmt(&config, check, &args),
        Command::Lint { args } => commands::lint(&config, &args),
        Command::Analyze { sourcemap, args } => {
            commands::analyze(&config, sourcemap.as_deref(), &args)
        }
        Command::Add {
            packages,
            dev,
            server,
            name,
            rev,
            path,
            no_sync,
        } => {
            let options = tools::wally::AddOptions {
                section: commands::dependency_section(dev, server),
                alias: name,
                rev,
                path,
                no_sync,
            };
            commands::add(&config, &packages, options)
        }
        Command::Remove {
            packages,
            dev,
            server,
            no_sync,
        } => commands::remove(&config, &packages, dev, server, no_sync),
        Command::Sync { locked } => commands::sync(&config, locked),
        Command::Lock {
            upgrade,
            upgrade_package,
            check,
        } => commands::lock(&config, upgrade, &upgrade_package, check),
        Command::Install {
            packages,
            dev,
            server,
            name,
            rev,
            path,
            no_sync,
            locked,
        } => {
            if packages.is_empty() {
                if dev || server || name.is_some() || rev.is_some() || path.is_some() || no_sync {
                    anyhow::bail!(
                        "--dev, --server, --name, --rev, --path, and --no-sync require package arguments"
                    );
                }
                commands::sync(&config, locked)
            } else {
                if locked {
                    anyhow::bail!("--locked cannot be used when adding packages");
                }
                let options = tools::wally::AddOptions {
                    section: commands::dependency_section(dev, server),
                    alias: name,
                    rev,
                    path,
                    no_sync,
                };
                commands::add(&config, &packages, options)
            }
        }
        Command::Rbx { action } => match action {
            RbxAction::Check { env } => rbx::check(&config, env.as_deref()).await,
            RbxAction::Sync {
                env,
                yes,
                allow_paid_badges,
            } => {
                let options = rbx::SyncOptions {
                    yes,
                    allow_paid_badges,
                };
                rbx::sync(&config, env.as_deref(), options).await
            }
            RbxAction::Import { universe } => {
                let path = loaded_from.unwrap_or_else(|| config::DEFAULT_CONFIG_FILE.into());
                rbx::import(&config, &path, universe).await
            }
            RbxAction::Publish { places, env, yes } => {
                rbx::publish(&config, env.as_deref(), &places, yes).await
            }
        },
        Command::Schema => {
            print!("{}", schema::render());
            Ok(())
        }
        Command::Plugin { args } => commands::plugin(&config, &args),
        Command::Lsp { args } => commands::lsp(&config, cli.config.as_deref(), &args),
        Command::Rustudio { args } => commands::rustudio(&config, &args),
        Command::Tool { name, args } => commands::tool(&config, name, &args).await,
    }
}

/// Bring the generated module up to date before a command that reads the game's
/// source, so it never has to be made by hand or kept in Git.
fn prepare_module(command: &Command, config: &EviConfig, path: Option<&Path>) -> Result<()> {
    match command {
        // These start the game, which then loads the assets.
        Command::Dev { .. } | Command::Run { .. } | Command::Test { .. } => {
            rbx::module::install(config)
        }
        Command::Build { local: true, .. }
        | Command::Check { .. }
        | Command::Analyze { .. }
        | Command::Sync { .. } => rbx::module::refresh(config),
        Command::Lsp { .. } => {
            // The editor should start even when two assets have the same name.
            if let Err(err) = rbx::module::refresh(config) {
                tracing::error!("[rbx]: {err:#}");
            }
            assets::watch(config, path, false);
            Ok(())
        }
        _ => Ok(()),
    }
}

struct OrigStderrWriter;

impl Write for OrigStderrWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        crate::tools::luau_lsp::write_orig_stderr(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn init_tracing(verbose: bool, use_stderr: bool) {
    let filter = if verbose {
        EnvFilter::new("evi=debug,info")
    } else {
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"))
    };

    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_target(verbose);

    // Route stderr tracing through the pre-redirect fd so logs cannot loop into the luau-lsp pipe.
    let stderr_ansi = io::stderr().is_terminal();
    match (verbose, use_stderr) {
        (true, true) => builder
            .with_ansi(stderr_ansi)
            .with_writer(|| OrigStderrWriter)
            .init(),
        (true, false) => builder.init(),
        (false, true) => builder
            .without_time()
            .with_ansi(stderr_ansi)
            .with_writer(|| OrigStderrWriter)
            .init(),
        (false, false) => builder.without_time().init(),
    }
}
