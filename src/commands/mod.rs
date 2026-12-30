use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, bail};

use crate::assets;
use crate::cli::ToolName;
use crate::config::{
    AutoOpen, DEFAULT_CONFIG_FILE, DEFAULT_MODULE, EviConfig, ToolEntry, render_default_toml,
};
use crate::diagnostics::{self, Severity, Summary};
use crate::launch::{LaunchTicket, RECONNECT_GRACE_PERIOD};
use crate::plugins::{self, Plugins};
use crate::rojo_bridge;
use crate::rustudio::{self, RunOutcome, Side};
use crate::rustudio_web::{self, RustudioWeb};
use crate::studio::{self, Place};
use crate::testing;
use crate::tools::{self, ToolKind};

pub fn init(force: bool, minimal: bool) -> Result<()> {
    let target = PathBuf::from(DEFAULT_CONFIG_FILE);
    if target.exists() && !force {
        bail!(
            "{} already exists (pass --force to overwrite)",
            target.display()
        );
    }

    let detected_project = detect_rojo_project();
    let rojo_project = detected_project
        .clone()
        .unwrap_or_else(|| "default.project.json".to_string());

    let content = render_default_toml(&rojo_project);
    fs::write(&target, content).with_context(|| format!("failed to write {}", target.display()))?;
    tracing::info!(path = %target.display(), "created file");

    if !minimal && detected_project.is_none() {
        let cwd_name = std::env::current_dir()
            .ok()
            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
            .unwrap_or_else(|| "roblox-project".to_string());
        scaffold_starter_project(&cwd_name)?;
    }
    ignore_in_git(Path::new(DEFAULT_MODULE))?;

    Ok(())
}

fn scaffold_starter_project(project_name: &str) -> Result<()> {
    let project_json = format!(
        r#"{{
  "name": "{project_name}",
  "tree": {{
    "$className": "DataModel",
    "ReplicatedStorage": {{
      "Shared": {{
        "$path": "src/shared"
      }}
    }},
    "ServerScriptService": {{
      "Server": {{
        "$path": "src/server"
      }}
    }},
    "StarterPlayer": {{
      "StarterPlayerScripts": {{
        "Client": {{
          "$path": "src/client"
        }}
      }}
    }},
    "Workspace": {{
      "$path": "src/workspace",
      "$properties": {{
        "FilteringEnabled": true
      }}
    }}
  }}
}}
"#
    );

    let files = [
        ("default.project.json", project_json.as_str()),
        (
            ".gitignore",
            "# Installed or written by evi\n/Packages/\n/ServerPackages/\n/DevPackages/\n\
             /build/\n/coverage/\n/src/shared/roblox.luau\n\n# Secrets\n.env\n",
        ),
        // Both sides of a merge are always wanted.
        (".gitattributes", "evi.lock merge=union\n"),
        (
            ".vscode/settings.json",
            "{\n  \"luau-lsp.server.path\": \"~/.evi/evi\",\n  \
             \"luau-lsp.sourcemap.autogenerate\": false,\n  \
             \"luau-lsp.sourcemap.enabled\": false\n}\n",
        ),
        (
            "src/shared/Hello.luau",
            "local Hello = {}\n\nfunction Hello.greet(name: string): string\n\treturn \"Hello from \" .. name\nend\n\nreturn Hello\n",
        ),
        (
            "src/server/init.server.luau",
            "local ReplicatedStorage = game:GetService(\"ReplicatedStorage\")\n\nlocal Hello = require(ReplicatedStorage.Shared.Hello)\nprint(Hello.greet(\"server\"))\n",
        ),
        (
            "src/client/init.client.luau",
            "local ReplicatedStorage = game:GetService(\"ReplicatedStorage\")\n\nlocal Hello = require(ReplicatedStorage.Shared.Hello)\nprint(Hello.greet(\"client\"))\n",
        ),
    ];

    for (rel_path, contents) in files {
        write_if_missing(Path::new(rel_path), contents)?;
    }

    for dir in ["src/workspace", "assets"].map(Path::new) {
        if !dir.exists() {
            fs::create_dir_all(dir)
                .with_context(|| format!("failed to create {}", dir.display()))?;
            tracing::info!(path = %dir.display(), "created directory");
        }
    }

    Ok(())
}

fn write_if_missing(path: &Path, contents: &str) -> Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
    }
    fs::write(path, contents).with_context(|| format!("failed to write {}", path.display()))?;
    tracing::info!(path = %path.display(), "created file");
    Ok(())
}

/// Have Git ignore a file that evi writes, when the project uses Git.
fn ignore_in_git(path: &Path) -> Result<()> {
    let gitignore = Path::new(".gitignore");
    if !gitignore.exists() && !Path::new(".git").exists() {
        return Ok(());
    }
    let mut contents = fs::read_to_string(gitignore).unwrap_or_default();
    let line = format!("/{}", path.display().to_string().replace('\\', "/"));
    let covered = contents.lines().map(str::trim).any(|existing| {
        let existing = existing.trim_start_matches('/');
        !existing.is_empty()
            && (existing == &line[1..]
                || (existing.ends_with('/') && line[1..].starts_with(existing)))
    });
    if covered {
        return Ok(());
    }
    if !contents.is_empty() && !contents.ends_with('\n') {
        contents.push('\n');
    }
    contents.push_str(&format!("{line}\n"));
    fs::write(gitignore, contents).context("failed to write .gitignore")?;
    tracing::info!("added {line} to .gitignore");
    Ok(())
}

fn detect_rojo_project() -> Option<String> {
    if Path::new("default.project.json").exists() {
        return Some("default.project.json".to_string());
    }

    let entries = fs::read_dir(".").ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.ends_with(".project.json") {
            return Some(name);
        }
    }

    None
}

pub async fn dev(
    config: &EviConfig,
    config_path: Option<&Path>,
    port: Option<u16>,
    no_syncback: bool,
    open_override: Option<bool>,
) -> Result<()> {
    if !config.tools.rojo.enabled {
        bail!("tool 'rojo' is disabled in evi.toml");
    }

    let listen_port = port.unwrap_or(config.bridge.listen_port);
    let host: IpAddr = config
        .bridge
        .listen_host
        .parse()
        .with_context(|| format!("invalid listen_host '{}'", config.bridge.listen_host))?;

    let project_path = config.project.rojo_project.clone();
    let rojo_entry = config.tools.rojo.clone();
    let studio_cfg = config.studio.clone();
    let rustudio_cfg = config.rustudio.clone();
    let opens = open_override.unwrap_or(studio_cfg.auto_open != AutoOpen::Local(false));
    let place = match opens {
        true => Some(studio::configured_place(config).await),
        false => None,
    };

    // The launch token travels inside the place file, so auto-connect can only
    // be offered when Studio opens a local place that evi can stamp. When
    // restarting evi dev for the same project, restore the previous ticket so
    // an already open Studio launched by evi can reconnect.
    let launch = match &place {
        _ if !studio_cfg.auto_connect => None,
        None => LaunchTicket::load_existing(&project_path, host, listen_port).map(Arc::new),
        Some((Place::Cloud { .. }, _)) => None,
        Some((Place::Local(_), _)) => {
            match LaunchTicket::load_or_generate(&project_path, host, listen_port) {
                Ok(ticket) => Some(Arc::new(ticket)),
                Err(err) => {
                    tracing::warn!(%err, "Studio auto-connect disabled");
                    None
                }
            }
        }
    };

    assets::watch(config, config_path, true);

    let syncback_enabled = config.bridge.enabled && config.bridge.syncback && !no_syncback;
    let url = format!("http://{}:{listen_port}", crate::launch::plugin_host(host));
    let plugins = Plugins::start(config, url)?;
    let project_root = std::env::current_dir().context("failed to get working directory")?;
    let tree_hook = plugins::tree_hook(config, project_root);
    let build_hook = Arc::clone(&tree_hook);
    // Studio and Rustudio web can both need the place at the same time.
    let place_lock = Arc::new(Mutex::new(()));
    let web = &config.rustudio.experimental_web;
    let web_launch = match web.enabled {
        true => match LaunchTicket::load_or_generate_web(&project_path, host, listen_port) {
            Ok(ticket) => Some(Arc::new(ticket)),
            Err(err) => {
                tracing::warn!(%err, "Rustudio web won't connect by itself");
                None
            }
        },
        false => None,
    };
    let rustudio_web = match web.enabled {
        true => {
            let place = studio::local_place_file(config);
            let (rojo, project) = (rojo_entry.clone(), project_path.clone());
            let (output, hook) = (place.clone(), Arc::clone(&tree_hook));
            let lock = Arc::clone(&place_lock);
            let settings = rustudio_web::Settings {
                place,
                ensure_place: Box::new(move || {
                    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
                    if output.exists() {
                        return Ok(());
                    }
                    let hook = Some(Arc::clone(&hook));
                    tools::rojo::build(&rojo, &project, &output, &[], hook)
                }),
                launch: web_launch.clone(),
                host,
                port: listen_port,
                studio_plugins: web.studio_plugins,
            };
            Some(Arc::new(RustudioWeb::new(settings).await?))
        }
        false => None,
    };
    let web_url = rustudio_web.as_ref().map(|web| web.url());
    let opens_web = web.auto_open && open_override != Some(false);
    let launches = [&launch, &web_launch]
        .into_iter()
        .flatten()
        .cloned()
        .collect();
    let evi_hook = rojo_bridge::build_rojo_hook(syncback_enabled, launches, plugins, rustudio_web);

    tokio::task::spawn_blocking(move || {
        tools::rojo::serve_in_process(
            &project_path,
            host,
            listen_port,
            evi_hook,
            Some(tree_hook),
            || {
            tracing::info!(
                project = %project_path.display(),
                host = %host,
                port = listen_port,
                syncback = syncback_enabled,
                "evi serving"
            );
            if let Some(url) = &web_url {
                tracing::info!("Rustudio web (experimental) is at {url}");
                if opens_web {
                    let (url, launch) = (url.clone(), web_launch.clone());
                    std::thread::spawn(move || open_rustudio_web(&url, launch.as_deref()));
                }
            }
            let Some((place, problem)) = place else {
                if launch.is_some() {
                    tracing::info!(
                        "ready for the existing Roblox Studio launched by evi to reconnect"
                    );
                }
                return;
            };
            if let Some(problem) = problem {
                tracing::warn!("opening the local place instead, because {problem}");
            }

            // LiveServer runs on_listening before entering rt.block_on(server),
            // so waiting on this thread would keep HTTP from accepting the
            // reclaim request. Run the wait and any fallback launch on a
            // separate thread instead.
            let launch = launch.clone();
            let project_path = project_path.clone();
            let rojo_entry = rojo_entry.clone();
            let studio_cfg = studio_cfg.clone();
            let build_hook = Arc::clone(&build_hook);
            let place_lock = Arc::clone(&place_lock);
            std::thread::spawn(move || {
                if let Some(ticket) = &launch {
                    if ticket.is_reattaching() {
                        tracing::info!(
                            "waiting for existing Roblox Studio launched by evi to reconnect"
                        );
                        if ticket.wait_for_reclaim(RECONNECT_GRACE_PERIOD) {
                            tracing::info!(
                                "reconnected to existing Roblox Studio launched by evi"
                            );
                            return;
                        }
                        tracing::info!(
                            "existing Roblox Studio did not reconnect, launching a new instance"
                        );
                        if let Err(err) = ticket.rotate() {
                            tracing::warn!(%err, "failed to rotate launch token, auto-connect may not work");
                        }
                    }
                }

                // Rustudio web gets the place once it's complete.
                let guard = place_lock.lock().unwrap_or_else(PoisonError::into_inner);
                if let Place::Local(file) = &place
                    && !file.exists()
                {
                    tracing::info!(
                        path = %file.display(),
                        "building local place before opening Roblox Studio"
                    );
                    if let Err(err) =
                        tools::rojo::build(&rojo_entry, &project_path, file, &[], Some(build_hook))
                    {
                        tracing::warn!(%err, "failed to build local place before opening Studio");
                        return;
                    }
                }
                if studio_cfg.auto_connect {
                    install_plugin(
                        &rojo_entry,
                        studio::launches_rustudio(&studio_cfg, &rustudio_cfg),
                    );
                }
                if let (Place::Local(file), Some(ticket)) = (&place, &launch) {
                    stamp_place(ticket, file, host, listen_port);
                }
                drop(guard);

                match (studio::open_place(&place, &studio_cfg, &rustudio_cfg), &place) {
                    (Ok(_), Place::Cloud { place_id, .. }) => tracing::info!(
                        "opening place {place_id} on Roblox, press Connect in the Rojo (evi) plugin there"
                    ),
                    (Ok(_), Place::Local(_)) => {}
                    (Err(err), _) => tracing::warn!(%err, "failed to auto-open Roblox Studio"),
                }
            });
        })
    })
    .await
    .context("Rojo serve task panicked")?
}

/// Open Rustudio web, unless there is still a tab with it from before evi restarted.
fn open_rustudio_web(url: &str, launch: Option<&LaunchTicket>) {
    if launch.is_some_and(|launch| {
        launch.is_reattaching() && launch.wait_for_reclaim(RECONNECT_GRACE_PERIOD)
    }) {
        tracing::info!("reconnected to Rustudio web in the browser");
        return;
    }
    if let Err(err) = opener::open(url) {
        tracing::warn!("failed to open a browser, open {url} yourself: {err}");
    }
}

/// Make sure the installed plugin is the one of this evi. A failure only costs
/// the connection, so it is logged rather than aborting the launch.
fn install_plugin(rojo_entry: &ToolEntry, in_rustudio: bool) {
    if in_rustudio {
        // `rojo plugin install` writes to Roblox Studio's plugins folder, which
        // Rustudio doesn't read, and fails outright on Linux.
        tracing::debug!(
            "opening Rustudio, load evi's plugin there with `studio.args = [\"--plugin\", FILE]`"
        );
        return;
    }
    // Installing is a no-op when the plugin on disk already matches this build,
    // so Studio instances that are already open aren't forced to reload it.
    if let Err(err) = tools::rojo::plugin(rojo_entry, &["install".to_string()]) {
        tracing::warn!(%err, "failed to install the Rojo Studio plugin, connecting may not work");
    }
}

/// Stamp the place with this process's token, so that Studio connects by itself.
fn stamp_place(ticket: &LaunchTicket, place: &Path, host: IpAddr, port: u16) {
    match ticket.stamp_place(place, host, port) {
        Ok(()) => tracing::debug!(path = %place.display(), "stamped place with launch token"),
        Err(err) => tracing::warn!(
            err = format!("{err:#}"),
            "could not stamp the place file, Studio will not auto-connect"
        ),
    }
}

/// Build a Rojo project with everything in it, for development.
pub fn build(
    config: &EviConfig,
    project: Option<&Path>,
    output: Option<&Path>,
    args: &[String],
) -> Result<()> {
    let project_root = std::env::current_dir().context("failed to get working directory")?;
    let hook = plugins::tree_hook(config, project_root);
    build_with_hook(config, project, output, args, Some(hook))
}

/// Build a Rojo project without what `[build]` in evi.toml leaves out.
pub fn build_for_players(
    config: &EviConfig,
    project: Option<&Path>,
    output: Option<&Path>,
    args: &[String],
) -> Result<()> {
    let project_root = std::env::current_dir().context("failed to get working directory")?;
    let additions = plugins::tree_hook(config, project_root.clone());
    // Aliases come second, so that none of them lead to something that isn't there.
    let hook = crate::exclude::tree_hook(&config.build, &project_root, additions)?;
    let has_dev_packages =
        !config.build.dev_packages && project_root.join(crate::exclude::DEV_PACKAGES).exists();
    if config
        .tools
        .rojo
        .bin
        .as_ref()
        .is_some_and(|bin| bin.exists())
        && (has_dev_packages || !config.build.exclude.is_empty())
    {
        tracing::warn!(
            "development files stay in the place, because evi can't leave them out with \
             another Rojo in tools.rojo.bin"
        );
    }
    build_with_hook(config, project, output, args, Some(hook))
}

/// Build a Rojo project without injecting the current project's aliases, used
/// for standalone external models such as a custom Jest package.
pub fn build_without_aliases(
    config: &EviConfig,
    project: Option<&Path>,
    output: Option<&Path>,
    args: &[String],
) -> Result<()> {
    build_with_hook(config, project, output, args, None)
}

fn build_with_hook(
    config: &EviConfig,
    project: Option<&Path>,
    output: Option<&Path>,
    args: &[String],
    tree_hook: Option<librojo::TreeHook>,
) -> Result<()> {
    let project = project.unwrap_or(&config.project.rojo_project);
    let output = output.unwrap_or(&config.project.build_output);
    let mut full_args = vec![
        "build".to_string(),
        project.display().to_string(),
        "-o".to_string(),
        output.display().to_string(),
    ];
    full_args.extend_from_slice(args);
    if tools::run_override_if_configured(ToolKind::Rojo, &config.tools.rojo, &full_args)? {
        return Ok(());
    }
    tools::rojo::build(&config.tools.rojo, project, output, args, tree_hook)
}

pub struct RunArgs {
    pub script: PathBuf,
    pub client: bool,
    pub place: Option<PathBuf>,
    pub project: Option<PathBuf>,
    pub timeout: f32,
    pub render: bool,
    pub verbose: bool,
}

pub fn run(config: &EviConfig, args: RunArgs) -> Result<()> {
    if args.timeout.is_nan() || args.timeout <= 0.0 {
        bail!("--timeout must be a positive number of seconds");
    }
    // Fail before building when there is no Rustudio to run the place in.
    rustudio::discover(&config.rustudio)?;

    let place = match args.place {
        Some(place) => place,
        None => {
            build(config, args.project.as_deref(), None, &[])?;
            config.project.build_output.clone()
        }
    };

    let options = rustudio::RunOptions {
        place,
        script: args.script,
        side: if args.client {
            Side::Client
        } else {
            Side::Server
        },
        timeout: args.timeout,
        render: args.render,
        server_only: false,
        simulated_fps: None,
        verbose: args.verbose,
    };
    let outcome = rustudio::run_script(&config.rustudio, &options)?;
    let _ = std::io::Write::flush(&mut std::io::stdout());
    match &outcome {
        RunOutcome::Passed => {}
        RunOutcome::EndedByScript(value) if value.is_empty() => {}
        RunOutcome::EndedByScript(value) => println!("{value}"),
        RunOutcome::ScriptFailed(message) => tracing::error!("{message}"),
        RunOutcome::OutputErrors(count) => {
            tracing::error!("the script finished, but the Output has {count} error line(s)")
        }
        RunOutcome::TimedOut => tracing::error!(
            "the script did not finish within {} seconds of Play",
            args.timeout
        ),
    }
    if outcome.is_success() {
        Ok(())
    } else {
        Err(tools::ToolExitError {
            tool: "rustudio",
            code: 1,
        }
        .into())
    }
}

pub fn rustudio(config: &EviConfig, args: &[String]) -> Result<()> {
    rustudio::run_raw(&config.rustudio, args)
}

/// Write a sourcemap for evi's own use: with every instance, and with paths that
/// hold wherever the project file is.
pub fn full_sourcemap(config: &EviConfig, project: Option<&Path>, output: &Path) -> Result<()> {
    let project = project.unwrap_or(&config.project.rojo_project);
    let args = [
        "sourcemap".to_string(),
        project.display().to_string(),
        "-o".to_string(),
        output.display().to_string(),
        "--include-non-scripts".to_string(),
        "--absolute".to_string(),
    ];
    if !tools::run_override_if_configured(ToolKind::Rojo, &config.tools.rojo, &args)? {
        tools::rojo::run_raw(&config.tools.rojo, &args)?;
    }
    Ok(())
}

/// Run `action` without the messages about files that nobody will look for, such
/// as Rojo announcing each one it writes.
pub fn quietly<T>(verbose: bool, action: impl FnOnce() -> Result<T>) -> Result<T> {
    if verbose {
        return action();
    }
    let warnings = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_target(false)
        .without_time()
        .finish();
    tracing::subscriber::with_default(warnings, action)
}

fn record_check_failure(
    name: &'static str,
    err: anyhow::Error,
    failed: &mut Vec<(&'static str, String)>,
) {
    if let Some(exit) = err.downcast_ref::<tools::ToolExitError>() {
        tracing::debug!(
            check = name,
            tool = exit.tool,
            code = exit.code,
            "check exited with non-zero status"
        );
    } else {
        tracing::error!(%err, "{name} failed");
    }
    failed.push((name, err.to_string()));
}

pub fn check(config: &EviConfig, fix: bool) -> Result<()> {
    let mut passed: Vec<&'static str> = Vec::new();
    let mut failed: Vec<(&'static str, String)> = Vec::new();
    let mut summaries: Vec<Summary> = Vec::new();

    if config.checks.fmt && config.tools.stylua.enabled {
        tracing::debug!("fmt");
        match run_fmt(config, !fix, &[], Some(&mut summaries)) {
            Ok(()) => passed.push("fmt"),
            Err(err) => record_check_failure("fmt", err, &mut failed),
        }
    }

    if config.checks.lint && config.tools.selene.enabled {
        tracing::debug!("lint");
        match run_lint(config, &[], Some(&mut summaries)) {
            Ok(()) => passed.push("lint"),
            Err(err) => record_check_failure("lint", err, &mut failed),
        }
    }

    if config.checks.analyze && config.tools.luau_lsp.enabled {
        tracing::debug!("analyze");
        match run_analyze(config, None, &[], Some(&mut summaries)) {
            Ok(()) => passed.push("analyze"),
            Err(err) => record_check_failure("analyze", err, &mut failed),
        }
    }

    for summary in &summaries {
        diagnostics::emit_summary(summary);
    }

    if failed.is_empty() {
        return Ok(());
    }

    let names: Vec<&str> = failed.iter().map(|(name, _)| *name).collect();
    diagnostics::emit_message(
        Severity::Error,
        format!(
            "{} failed ({}), {} passed",
            diagnostics::plural(failed.len(), "check"),
            names.join(", "),
            passed.len()
        ),
    );
    Err(tools::ToolExitError {
        tool: "check",
        code: 1,
    }
    .into())
}

pub fn fmt(config: &EviConfig, check_only: bool, args: &[String]) -> Result<()> {
    run_fmt(config, check_only, args, None)
}

fn run_fmt(
    config: &EviConfig,
    check_only: bool,
    args: &[String],
    summaries: Option<&mut Vec<Summary>>,
) -> Result<()> {
    let mut full_args = Vec::new();
    if check_only {
        full_args.push("--check".to_string());
    }
    if args.is_empty() {
        for dir in &config.project.src_dirs {
            full_args.push(dir.display().to_string());
        }
    } else {
        full_args.extend_from_slice(args);
    }
    if tools::run_override_if_configured(ToolKind::Stylua, &config.tools.stylua, &full_args)? {
        return Ok(());
    }
    tools::stylua::run_with_summaries(
        &config.tools.stylua,
        &config.fmt,
        check_only,
        &config.project.src_dirs,
        args,
        "fmt",
        summaries,
    )
}

pub fn lint(config: &EviConfig, args: &[String]) -> Result<()> {
    run_lint(config, args, None)
}

fn run_lint(
    config: &EviConfig,
    args: &[String],
    summaries: Option<&mut Vec<Summary>>,
) -> Result<()> {
    let mut full_args = Vec::new();
    if args.is_empty() {
        for dir in &config.project.src_dirs {
            full_args.push(dir.display().to_string());
        }
    } else {
        full_args.extend_from_slice(args);
    }
    if tools::run_override_if_configured(ToolKind::Selene, &config.tools.selene, &full_args)? {
        return Ok(());
    }
    tools::selene::lint_with_summaries(
        &config.tools.selene,
        &config.lint,
        &config.project.src_dirs,
        args,
        "lint",
        summaries,
    )
}

pub fn analyze(config: &EviConfig, sourcemap: Option<&Path>, args: &[String]) -> Result<()> {
    run_analyze(config, sourcemap, args, None)
}

/// The sourcemap that analysis reads.
enum AnalysisSourcemap {
    /// Made for this run, and deleted with its directory.
    Temporary(testing::WorkDir),
    File(PathBuf),
    /// There is none, or luau-lsp's own arguments name one already.
    None,
}

impl AnalysisSourcemap {
    fn path(&self) -> Option<PathBuf> {
        match self {
            Self::Temporary(dir) => Some(dir.0.join("sourcemap.json")),
            Self::File(path) => Some(path.clone()),
            Self::None => None,
        }
    }
}

/// Pick the sourcemap for an analysis. The project's own `sourcemap.json` may be
/// out of date and belongs to other tools, so it is neither read nor written as
/// long as evi can make another.
fn analysis_sourcemap(
    config: &EviConfig,
    explicit: Option<&Path>,
    args: &[String],
) -> Result<AnalysisSourcemap> {
    let forwarded = tools::luau_lsp::has_flag(args, "--sourcemap")
        || tools::luau_lsp::has_flag(&config.tools.luau_lsp.args, "--sourcemap");
    if let Some(path) = explicit {
        if forwarded {
            bail!("--sourcemap is also in the arguments for luau-lsp, which takes only one");
        }
        if !path.is_file() {
            bail!("the sourcemap {} does not exist", path.display());
        }
        return Ok(AnalysisSourcemap::File(path.to_path_buf()));
    }
    if forwarded {
        return Ok(AnalysisSourcemap::None);
    }
    if !config.tools.rojo.enabled || !config.project.rojo_project.exists() {
        let path = &config.project.sourcemap_path;
        return Ok(if path.exists() {
            AnalysisSourcemap::File(path.clone())
        } else {
            AnalysisSourcemap::None
        });
    }

    let dir = testing::WorkDir(rustudio::scratch_dir()?);
    let output = dir.0.join("sourcemap.json");
    quietly(tracing::enabled!(tracing::Level::DEBUG), || {
        full_sourcemap(config, None, &output)
    })
    .context("failed to make a sourcemap for the analysis")?;
    Ok(AnalysisSourcemap::Temporary(dir))
}

fn run_analyze(
    config: &EviConfig,
    sourcemap: Option<&Path>,
    args: &[String],
    summaries: Option<&mut Vec<Summary>>,
) -> Result<()> {
    // Holds on to the temporary file until the analysis is over.
    let sourcemap = analysis_sourcemap(config, sourcemap, args)?;
    let sourcemap_path = sourcemap.path();
    let mut full_args = vec!["analyze".to_string()];
    if let Some(path) = &sourcemap_path {
        full_args.push("--sourcemap".to_string());
        full_args.push(path.display().to_string());
    }
    if args.is_empty() {
        for dir in &config.project.src_dirs {
            full_args.push(dir.display().to_string());
        }
    } else {
        full_args.extend_from_slice(args);
    }
    if tools::run_override_if_configured(ToolKind::LuauLsp, &config.tools.luau_lsp, &full_args)? {
        return Ok(());
    }
    tools::luau_lsp::analyze_with_summaries(
        &config.luau_lsp(),
        sourcemap_path.as_deref(),
        &config.project.src_dirs,
        args,
        summaries,
    )
}

pub fn dependency_section(dev: bool, server: bool) -> tools::wally::DependencySection {
    if dev {
        tools::wally::DependencySection::Dev
    } else if server {
        tools::wally::DependencySection::Server
    } else {
        tools::wally::DependencySection::Dependencies
    }
}

pub fn add(
    config: &EviConfig,
    packages: &[String],
    options: tools::wally::AddOptions,
) -> Result<()> {
    if !config.tools.wally.enabled {
        bail!("tool 'wally' is disabled in evi.toml");
    }
    tools::wally::add(packages, options)
}

pub fn remove(
    config: &EviConfig,
    packages: &[String],
    dev: bool,
    server: bool,
    no_sync: bool,
) -> Result<()> {
    if !config.tools.wally.enabled {
        bail!("tool 'wally' is disabled in evi.toml");
    }
    tools::wally::remove(packages, dependency_section(dev, server), no_sync)
}

pub fn sync(config: &EviConfig, locked: bool) -> Result<()> {
    if !config.tools.wally.enabled {
        bail!("tool 'wally' is disabled in evi.toml");
    }
    if !locked {
        tools::wally::ensure_manifest()?;
    }
    // Another Wally doesn't know packages from Git.
    if !locked
        && !tools::wally::has_git_dependencies()?
        && tools::run_override_if_configured(
            ToolKind::Wally,
            &config.tools.wally,
            &["install".to_string()],
        )?
    {
        return Ok(());
    }
    tools::wally::sync(locked)
}

pub fn lock(
    config: &EviConfig,
    upgrade: bool,
    upgrade_packages: &[String],
    check: bool,
) -> Result<()> {
    if !config.tools.wally.enabled {
        bail!("tool 'wally' is disabled in evi.toml");
    }
    if !check {
        tools::wally::ensure_manifest()?;
    }
    tools::wally::lock(upgrade, upgrade_packages, check)
}

pub fn plugin(config: &EviConfig, args: &[String]) -> Result<()> {
    let mut full_args = vec!["plugin".to_string()];
    full_args.extend_from_slice(args);
    if tools::run_override_if_configured(ToolKind::Rojo, &config.tools.rojo, &full_args)? {
        return Ok(());
    }
    tools::rojo::plugin(&config.tools.rojo, args)
}

pub fn lsp(config: &EviConfig, config_path: Option<&Path>, args: &[String]) -> Result<()> {
    if !config.tools.luau_lsp.enabled {
        anyhow::bail!("tool 'luau-lsp' is disabled in evi.toml");
    }

    let wants_raw = args.iter().any(|arg| {
        matches!(
            arg.as_str(),
            "--raw" | "--pipe" | "--delay-startup" | "--help" | "-h"
        ) || arg.starts_with("--pipe=")
    });

    if wants_raw {
        let mut full_args = vec!["lsp".to_string()];
        for arg in args {
            if arg != "--raw" {
                full_args.push(arg.clone());
            }
        }
        if tools::run_override_if_configured(ToolKind::LuauLsp, &config.tools.luau_lsp, &full_args)?
        {
            return Ok(());
        }
        return tools::luau_lsp::run_raw(&config.luau_lsp(), &full_args);
    }

    crate::lsp::run_proxy(config, config_path, args)
}

pub async fn tool(config: &EviConfig, name: ToolName, args: &[String]) -> Result<()> {
    let kind = ToolKind::from_cli(name);
    tools::run_tool(kind, config, args).await
}
