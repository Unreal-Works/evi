//! Rustudio integration.
//!
//! [Rustudio](https://github.com/rustudio-org/rustudio) reimplements Roblox
//! Studio natively, including a headless mode that plays places, runs Luau and
//! reports results without a display or GPU. That makes it useful wherever
//! Roblox Studio itself cannot run, such as Linux CI and cloud machines.
//!
//! Unlike the tools evi bundles, Rustudio is installed and updated by the user.
//! evi only discovers it and calls it as a separate program.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::{self, BufRead as _, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::config::RustudioConfig;
use crate::tools::ToolExitError;

/// Environment variable that points evi at a Rustudio binary.
pub const BIN_ENV: &str = "EVI_RUSTUDIO";
/// When the simulated clock starts, in seconds since 1970.
const EPOCH_ENV: &str = "RUSTUDIO_EPOCH";

const EXE_NAME: &str = if cfg!(windows) {
    "rustudio.exe"
} else {
    "rustudio"
};

/// Where a Rustudio binary was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// `rustudio.bin` in evi.toml.
    Config,
    /// The `EVI_RUSTUDIO` environment variable.
    Env,
    /// A `rustudio` executable on `PATH`.
    Path,
    /// A default location used by Rustudio's own installers.
    InstallDir,
}

impl Source {
    pub fn describe(self) -> &'static str {
        match self {
            Source::Config => "rustudio.bin in evi.toml",
            Source::Env => BIN_ENV,
            Source::Path => "PATH",
            Source::InstallDir => "Rustudio's default install location",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Discovered {
    pub path: PathBuf,
    pub source: Source,
}

/// Everything discovery reads from the environment, so it can be tested.
#[derive(Debug, Default)]
struct SearchEnv {
    config_bin: Option<PathBuf>,
    env_bin: Option<OsString>,
    path: Option<OsString>,
    install_candidates: Vec<PathBuf>,
}

impl SearchEnv {
    fn from_process(config: &RustudioConfig) -> Self {
        Self {
            config_bin: config.bin.clone(),
            env_bin: env::var_os(BIN_ENV).filter(|value| !value.is_empty()),
            path: env::var_os("PATH"),
            install_candidates: install_candidates(),
        }
    }
}

/// Find the Rustudio binary to use.
///
/// Explicit settings win and must exist: `rustudio.bin` in evi.toml, then the
/// `EVI_RUSTUDIO` environment variable. Otherwise evi looks for `rustudio` on
/// `PATH`, then in the locations Rustudio's installers use.
pub fn discover(config: &RustudioConfig) -> Result<Discovered> {
    discover_in(&SearchEnv::from_process(config))
}

fn discover_in(search: &SearchEnv) -> Result<Discovered> {
    if let Some(bin) = &search.config_bin {
        return explicit(bin, Source::Config);
    }
    if let Some(bin) = &search.env_bin {
        return explicit(Path::new(bin), Source::Env);
    }
    if let Some(path) = search.path.as_ref().and_then(find_on_path) {
        return Ok(Discovered {
            path,
            source: Source::Path,
        });
    }
    if let Some(path) = search
        .install_candidates
        .iter()
        .find(|candidate| is_executable(candidate))
    {
        return Ok(Discovered {
            path: path.clone(),
            source: Source::InstallDir,
        });
    }

    bail!(
        "could not find Rustudio. Install it from https://github.com/rustudio-org/rustudio, \
         then put `rustudio` on PATH, set {BIN_ENV}, or set rustudio.bin in evi.toml"
    )
}

fn explicit(bin: &Path, source: Source) -> Result<Discovered> {
    // A bare name such as `rustudio` is looked up on PATH like a shell would.
    let resolved = if bin.components().count() == 1 && !bin.exists() {
        env::var_os("PATH")
            .and_then(|path| find_named_on_path(&path, bin.as_os_str()))
            .unwrap_or_else(|| bin.to_path_buf())
    } else {
        bin.to_path_buf()
    };
    if !resolved.is_file() {
        bail!(
            "Rustudio binary {} from {} does not exist",
            bin.display(),
            source.describe()
        );
    }
    Ok(Discovered {
        path: resolved,
        source,
    })
}

fn find_on_path(path: &OsString) -> Option<PathBuf> {
    find_named_on_path(path, EXE_NAME.as_ref())
}

fn find_named_on_path(path: &OsString, name: &std::ffi::OsStr) -> Option<PathBuf> {
    env::split_paths(path)
        .filter(|dir| !dir.as_os_str().is_empty())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

/// The locations Rustudio's own installers write to.
fn install_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if cfg!(windows) {
        // tools/windows/install.ps1 defaults to %LOCALAPPDATA%\Programs\rustudio.
        if let Some(local) = env::var_os("LOCALAPPDATA") {
            candidates.push(
                PathBuf::from(local)
                    .join("Programs")
                    .join("rustudio")
                    .join(EXE_NAME),
            );
        }
    } else if cfg!(target_os = "macos") {
        let bundle_exe = Path::new("rustudio.app")
            .join("Contents")
            .join("MacOS")
            .join("rustudio");
        candidates.push(Path::new("/Applications").join(&bundle_exe));
        if let Some(home) = env::var_os("HOME") {
            candidates.push(PathBuf::from(home).join("Applications").join(&bundle_exe));
        }
    } else if let Some(home) = env::var_os("HOME") {
        // install.sh defaults to --prefix ~/.local.
        candidates.push(
            PathBuf::from(home)
                .join(".local")
                .join("bin")
                .join(EXE_NAME),
        );
    }
    candidates
}

fn is_executable(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// The content folder that Rustudio loads `rbxasset://` paths from, found the
/// way Rustudio finds it. `None` until Rustudio has one, since creating it
/// would stop Rustudio from downloading its own.
pub fn content_dir() -> Option<PathBuf> {
    let set = |name: &str| {
        env::var_os(name)
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
    };
    if let Some(dir) = set("RUSTUDIO_CONTENT_DIR") {
        return Some(dir);
    }
    let home = set(if cfg!(windows) { "USERPROFILE" } else { "HOME" })?;
    let data = if cfg!(windows) {
        set("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData/Local"))
    } else if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join(".local/share")
    };
    let link = data.join("rustudio/content");
    if link.is_dir() {
        return Some(link);
    }
    let downloaded =
        set("RUSTUDIO_STUDIO_DOWNLOAD_DIR").unwrap_or_else(|| data.join("rustudio/studio"));
    downloaded
        .join(".rustudio-studio-version")
        .is_file()
        .then(|| downloaded.join("content"))
}

/// Run Rustudio with raw arguments, inheriting stdio.
pub fn run_raw(config: &RustudioConfig, args: &[String]) -> Result<()> {
    let rustudio = discover(config)?;
    tracing::debug!(
        path = %rustudio.path.display(),
        source = rustudio.source.describe(),
        "using Rustudio"
    );
    let status = Command::new(&rustudio.path)
        .args(&config.args)
        .args(args)
        .status()
        .with_context(|| format!("failed to run Rustudio at {}", rustudio.path.display()))?;
    if status.success() {
        return Ok(());
    }
    Err(ToolExitError {
        tool: "rustudio",
        code: status.code().unwrap_or(1),
    }
    .into())
}

/// Which side of Play a script runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Server,
    Client,
}

#[derive(Debug, Clone)]
pub struct RunOptions {
    pub place: PathBuf,
    pub script: PathBuf,
    pub side: Side,
    /// Seconds of Play after which the run is stopped.
    pub timeout: f32,
    /// Draw frames offscreen instead of skipping rendering entirely.
    pub render: bool,
    /// Start only the server with no simulated client or player join wait.
    pub server_only: bool,
    /// Steps a second on a simulated clock, which goes as fast as it can. `None` is
    /// real time.
    pub simulated_fps: Option<u32>,
    /// Print Rustudio's own log lines as well as script output.
    pub verbose: bool,
}

/// What a finished run looked like.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOutcome {
    /// The script returned without an error and nothing else errored.
    Passed,
    /// The script itself raised an error.
    ScriptFailed(String),
    /// Something else in the place wrote errors to the Output.
    OutputErrors(usize),
    /// The script called StudioTestService:EndTest itself.
    EndedByScript(String),
    /// The run hit the timeout before the script finished.
    TimedOut,
}

impl RunOutcome {
    pub fn is_success(&self) -> bool {
        matches!(self, RunOutcome::Passed | RunOutcome::EndedByScript(_))
    }
}

const END_OK: &str = "evi:ok";
const END_ERROR_PREFIX: &str = "evi:error\n";
/// Rustudio's name for `--luau` chunks.
pub const HARNESS: &str = "harness";
/// Name of the LocalScript that carries a client-side script.
const CLIENT_SCRIPT_NAME: &str = "EviRunScript";

/// Luau expression that ends the run with the script's result.
fn end_value() -> String {
    format!(
        "if __evi_ok then \"{END_OK}\" else \"{}\" .. tostring(__evi_err)",
        END_ERROR_PREFIX.escape_default()
    )
}

/// Wrap a user script in `xpcall`, followed by `finish(value)`.
///
/// The prelude goes on the script's first line so line numbers in errors
/// still match the file.
fn wrap(prelude: &str, source: &str, finish: &str) -> String {
    format!(
        "{prelude} local __evi_ok, __evi_err = xpcall(function(...) {source}\n\
         end, debug.traceback)\n\
         {finish}({})\n",
        end_value()
    )
}

/// Build the Luau that Rustudio runs on the server when Play starts.
///
/// It waits for the simulated player to join and one frame more first:
/// ending Play before the client has finished connecting logs a disconnect
/// error. A client-side script is
/// handed to that player as a LocalScript and reports back over a remote,
/// because only the server may call StudioTestService:EndTest.
fn harness_source(source: &str, side: Side, server_only: bool) -> String {
    const WAIT_FOR_PLAYER: &str = "local __evi_players = game:GetService(\"Players\") \
         local __evi_player = __evi_players:GetPlayers()[1] or __evi_players.PlayerAdded:Wait() \
         game:GetService(\"RunService\").Heartbeat:Wait()";
    const END_TEST: &str = "game:GetService(\"StudioTestService\"):EndTest";

    match side {
        // The frame's wait lets an EndTest from the script itself win.
        Side::Server => {
            let prelude = if server_only { "" } else { WAIT_FOR_PLAYER };
            wrap(prelude, source, &format!("task.wait() {END_TEST}"))
        }
        Side::Client => {
            let client = wrap(
                "local __evi_remote = game:GetService(\"ReplicatedStorage\"):WaitForChild(\"EviRun\")",
                source,
                "__evi_remote:FireServer",
            );
            let level = long_string_level(&client);
            format!(
                "local remote = Instance.new(\"RemoteEvent\")\n\
                 remote.Name = \"EviRun\"\n\
                 remote.Parent = game:GetService(\"ReplicatedStorage\")\n\
                 remote.OnServerEvent:Connect(function(_, value)\n\
                 \ttask.wait()\n\
                 \t{END_TEST}(value)\n\
                 end)\n\
                 {WAIT_FOR_PLAYER}\n\
                 local script = Instance.new(\"LocalScript\")\n\
                 script.Name = \"{CLIENT_SCRIPT_NAME}\"\n\
                 script.Source = [{level}[{client}]{level}]\n\
                 script.Parent = __evi_player:WaitForChild(\"PlayerGui\")\n"
            )
        }
    }
}

/// The `=` run for a long string that `text` cannot close early.
fn long_string_level(text: &str) -> String {
    let mut level = String::new();
    while text.contains(&format!("]{level}]")) {
        level.push('=');
    }
    level
}

/// Point chunk names in Rustudio's output back at the user's script file.
fn rename_chunks(text: &str, script_name: &str) -> String {
    let renamed = text.replace(&format!("{HARNESS}:"), &format!("{script_name}:"));
    let marker = format!(".{CLIENT_SCRIPT_NAME}:");
    let mut out = String::with_capacity(renamed.len());
    let mut rest = renamed.as_str();
    while let Some(index) = rest.find(&marker) {
        // Drop the instance path in front of the LocalScript's name.
        let start = rest[..index]
            .rfind(|c: char| c.is_whitespace() || c == '(' || c == '"')
            .map(|i| i + 1)
            .unwrap_or(0);
        out.push_str(&rest[..start]);
        out.push_str(script_name);
        out.push(':');
        rest = &rest[index + marker.len()..];
    }
    out.push_str(rest);
    out
}

#[derive(Debug, Deserialize)]
struct RunResult {
    ended: Option<String>,
    end_test_value: Option<serde_json::Value>,
    #[serde(default)]
    errors: usize,
    #[serde(default)]
    output: Vec<OutputLine>,
}

#[derive(Debug, Deserialize)]
struct OutputLine {
    level: String,
    text: String,
}

/// Build a place's command line for a headless script run.
fn run_args(options: &RunOptions, wrapper: &Path, result: &Path) -> Vec<String> {
    let mut args = vec![options.place.display().to_string()];
    if options.server_only {
        args.push("--no-ui".to_string());
        args.push("--play-multi".to_string());
        args.push("0".to_string());
    } else {
        args.push("--play-only".to_string());
    }
    if let Some(fps) = options.simulated_fps {
        args.push("--fixed-dt".to_string());
        args.push(format!("{fps}hz"));
    }
    args.extend([
        if options.render {
            "--headless"
        } else {
            "--no-render"
        }
        .to_string(),
        "--no-plugins".to_string(),
        "--from-play".to_string(),
        "--seconds".to_string(),
        options.timeout.to_string(),
        "--luau".to_string(),
        "server".to_string(),
        format!("{}@0", wrapper.display()),
        "--result".to_string(),
        result.display().to_string(),
    ]);
    args
}

/// When the script printed each of its marks, by number.
pub type Marks = BTreeMap<usize, Instant>;

/// Rustudio stopped before the run finished.
#[derive(Debug)]
pub struct Crash {
    status: ExitStatus,
    /// What it printed until then.
    pub log: String,
}

impl fmt::Display for Crash {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        write!(
            f,
            "Rustudio exited with {} without writing a result",
            self.status
        )
    }
}

impl std::error::Error for Crash {}

/// What a script run left behind: how it ended and the Output it wrote.
pub struct ScriptRun {
    pub outcome: RunOutcome,
    pub marks: Marks,
    output: Vec<OutputLine>,
    script_name: String,
}

impl ScriptRun {
    /// Rewrite every line of the Output before it is printed.
    pub fn map_output(&mut self, rewrite: impl Fn(&str) -> String) {
        for line in &mut self.output {
            line.text = rewrite(&line.text);
        }
    }

    /// The level and text of each line, without Rustudio's own status lines
    /// unless `verbose` is set.
    pub fn output(&self, verbose: bool) -> impl Iterator<Item = (&str, String)> {
        self.output.iter().filter_map(move |line| {
            let text = visible_line(line, verbose)?;
            Some((line.level.as_str(), rename_chunks(text, &self.script_name)))
        })
    }

    /// Print the Output in order. Rustudio's own status lines are left out
    /// unless `verbose` is set.
    pub fn print_output(&self, verbose: bool) {
        for (level, text) in self.output(verbose) {
            match level {
                "error" | "warning" => {
                    // Keep script output and diagnostics in Output order.
                    let _ = io::stdout().flush();
                    if level == "error" {
                        tracing::error!("{text}");
                    } else {
                        tracing::warn!("{text}");
                    }
                }
                _ => println!("{text}"),
            }
        }
    }
}

/// Run a Luau script inside a place with a headless Rustudio and report
/// its output.
pub fn run_script(config: &RustudioConfig, options: &RunOptions) -> Result<RunOutcome> {
    let source = fs::read_to_string(&options.script)
        .with_context(|| format!("failed to read {}", options.script.display()))?;
    let run = run_source(config, options, &source, |_, _| {}).inspect_err(|err| {
        if let Some(crash) = err.downcast_ref::<Crash>() {
            eprint!("{}", crash.log);
        }
    })?;
    run.print_output(options.verbose);
    Ok(run.outcome)
}

/// Like [`run_script`], with the script's source given directly.
/// `options.script` only names it in the output.
///
/// `on_live` gets what the script warns about after `evi:live`, as soon as it does, and
/// the marks until then. That stays out of the output.
pub fn run_source(
    config: &RustudioConfig,
    options: &RunOptions,
    source: &str,
    on_live: impl FnMut(&str, &Marks),
) -> Result<ScriptRun> {
    let rustudio = discover(config)?;
    tracing::debug!(
        path = %rustudio.path.display(),
        source = rustudio.source.describe(),
        "using Rustudio"
    );

    let work_dir = scratch_dir()?;
    let wrapper = work_dir.join("run.luau");
    let result_path = work_dir.join("result.json");
    fs::write(
        &wrapper,
        harness_source(source, options.side, options.server_only),
    )
    .with_context(|| format!("failed to write {}", wrapper.display()))?;

    let mut command = Command::new(&rustudio.path);
    if options.simulated_fps.is_some() && env::var_os(EPOCH_ENV).is_none() {
        // The simulated clock would start on a fixed date.
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        command.env(EPOCH_ENV, now.as_secs().to_string());
    }
    let child = command
        .args(&config.args)
        .args(run_args(options, &wrapper, &result_path))
        .env("RUSTUDIO_NO_UPDATE_CHECK", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn();
    let finished = child.and_then(|mut child| {
        let log = watch(child.stderr.take().expect("stderr is piped"), on_live);
        Ok((child.wait()?, log?))
    });
    let raw = fs::read_to_string(&result_path);
    let _ = fs::remove_dir_all(&work_dir);
    let (status, (stderr, marks)) = finished
        .with_context(|| format!("failed to run Rustudio at {}", rustudio.path.display()))?;

    let raw = match raw {
        Ok(raw) => raw,
        Err(_) => {
            let log = String::from_utf8_lossy(&stderr).into_owned();
            return Err(Crash { status, log }.into());
        }
    };
    let mut result: RunResult =
        serde_json::from_str(&raw).context("failed to parse Rustudio's run result")?;
    result
        .output
        .retain(|line| mark_in(line.text.as_bytes()).is_none() && live_in(&line.text).is_none());

    let script_name = options.script.display().to_string();
    Ok(ScriptRun {
        outcome: outcome(&result, &script_name),
        marks,
        output: result.output,
        script_name,
    })
}

/// Read what Rustudio prints until it exits, and note when each mark came.
fn watch(stderr: impl Read, mut on_live: impl FnMut(&str, &Marks)) -> io::Result<(Vec<u8>, Marks)> {
    let mut stderr = io::BufReader::new(stderr);
    let mut text = Vec::new();
    let mut marks = BTreeMap::new();
    loop {
        let start = text.len();
        if stderr.read_until(b'\n', &mut text)? == 0 {
            return Ok((text, marks));
        }
        if let Some(mark) = mark_in(&text[start..]) {
            marks.insert(mark, Instant::now());
        } else if let Some(live) = live_in(&String::from_utf8_lossy(&text[start..])) {
            on_live(live, &marks);
            text.truncate(start);
        }
    }
}

/// What a line such as `[Server] evi:live {}  —  harness:12` has for evi.
fn live_in(line: &str) -> Option<&str> {
    let (_, rest) = line.split_once("[Server] evi:live ")?;
    Some(rest.rsplit_once("  —  ").map_or(rest, |(live, _)| live))
}

/// The number of a line such as `[Server] evi:mark 3  —  harness:12`.
fn mark_in(line: &[u8]) -> Option<usize> {
    const MARK: &[u8] = b"evi:mark ";
    let start = line.windows(MARK.len()).position(|part| part == MARK)? + MARK.len();
    let number = line[start..].split(|byte| !byte.is_ascii_digit()).next()?;
    std::str::from_utf8(number).ok()?.parse().ok()
}

/// Script output, warnings and errors are shown; Rustudio's own status
/// lines only with --verbose.
fn visible_line(line: &OutputLine, verbose: bool) -> Option<&str> {
    if verbose || line.level != "info" {
        return Some(&line.text);
    }
    let text = line.text.as_str();
    if text.starts_with("[Server]") || text.starts_with("[Client]") {
        return Some(text);
    }
    None
}

fn outcome(result: &RunResult, script_name: &str) -> RunOutcome {
    let value = match &result.end_test_value {
        Some(serde_json::Value::String(value)) => Some(value.clone()),
        Some(serde_json::Value::Null) | None => None,
        Some(other) => Some(other.to_string()),
    };
    match (result.ended.as_deref(), value) {
        (Some("EndTest"), Some(value)) if value == END_OK => {
            if result.errors > 0 {
                RunOutcome::OutputErrors(result.errors)
            } else {
                RunOutcome::Passed
            }
        }
        (Some("EndTest"), Some(value)) => match value.strip_prefix(END_ERROR_PREFIX) {
            Some(message) => RunOutcome::ScriptFailed(rename_chunks(message, script_name)),
            None => RunOutcome::EndedByScript(value),
        },
        (Some("EndTest"), None) => RunOutcome::EndedByScript(String::new()),
        _ => RunOutcome::TimedOut,
    }
}

/// A new, empty directory for one run's files.
pub fn scratch_dir() -> Result<PathBuf> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("evi-run-{}-{nanos}-{seq}", std::process::id()));
    fs::create_dir_all(&dir).with_context(|| format!("failed to create {}", dir.display()))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = scratch_dir().expect("temp dir").join(name);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }

        fn executable(&self, relative: &str) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
            fs::write(&path, "").expect("write fake binary");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755))
                    .expect("make executable");
            }
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            if let Some(parent) = self.0.parent() {
                let _ = fs::remove_dir_all(parent);
            }
        }
    }

    #[test]
    fn config_bin_wins_over_everything() {
        let dir = TempDir::new("config");
        let configured = dir.executable("configured/rustudio");
        let on_path = dir.executable(&format!("path/{EXE_NAME}"));
        let search = SearchEnv {
            config_bin: Some(configured.clone()),
            env_bin: Some(on_path.clone().into_os_string()),
            path: Some(on_path.parent().expect("dir").as_os_str().to_owned()),
            install_candidates: vec![],
        };
        let found = discover_in(&search).expect("found");
        assert_eq!(found.path, configured);
        assert_eq!(found.source, Source::Config);
    }

    #[test]
    fn env_var_wins_over_path() {
        let dir = TempDir::new("env");
        let from_env = dir.executable("env/rustudio-nightly");
        let on_path = dir.executable(&format!("path/{EXE_NAME}"));
        let search = SearchEnv {
            env_bin: Some(from_env.clone().into_os_string()),
            path: Some(on_path.parent().expect("dir").as_os_str().to_owned()),
            ..SearchEnv::default()
        };
        let found = discover_in(&search).expect("found");
        assert_eq!(found.path, from_env);
        assert_eq!(found.source, Source::Env);
    }

    #[test]
    fn missing_explicit_bin_is_an_error() {
        let dir = TempDir::new("missing");
        let on_path = dir.executable(&format!("path/{EXE_NAME}"));
        let search = SearchEnv {
            config_bin: Some(dir.0.join("nope/rustudio")),
            path: Some(on_path.parent().expect("dir").as_os_str().to_owned()),
            ..SearchEnv::default()
        };
        let err = discover_in(&search).expect_err("should not fall back");
        assert!(err.to_string().contains("rustudio.bin in evi.toml"));
    }

    #[test]
    fn finds_rustudio_on_path() {
        let dir = TempDir::new("path");
        let empty = dir.0.join("empty");
        fs::create_dir_all(&empty).expect("empty dir");
        let on_path = dir.executable(&format!("bin/{EXE_NAME}"));
        let path = env::join_paths([empty, on_path.parent().expect("dir").to_path_buf()])
            .expect("join paths");
        let search = SearchEnv {
            path: Some(path),
            install_candidates: vec![dir.executable("install/rustudio")],
            ..SearchEnv::default()
        };
        let found = discover_in(&search).expect("found");
        assert_eq!(found.path, on_path);
        assert_eq!(found.source, Source::Path);
    }

    #[cfg(unix)]
    #[test]
    fn skips_files_that_are_not_executable() {
        let dir = TempDir::new("noexec");
        let plain = dir.0.join("bin").join(EXE_NAME);
        fs::create_dir_all(plain.parent().expect("parent")).expect("bin dir");
        fs::write(&plain, "").expect("plain file");
        let installed = dir.executable("install/rustudio");
        let search = SearchEnv {
            path: Some(plain.parent().expect("dir").as_os_str().to_owned()),
            install_candidates: vec![installed.clone()],
            ..SearchEnv::default()
        };
        let found = discover_in(&search).expect("found");
        assert_eq!(found.path, installed);
        assert_eq!(found.source, Source::InstallDir);
    }

    #[test]
    fn reports_how_to_install_when_nothing_is_found() {
        let err = discover_in(&SearchEnv::default()).expect_err("nothing installed");
        let message = err.to_string();
        assert!(message.contains("rustudio-org/rustudio"));
        assert!(message.contains(BIN_ENV));
    }

    #[test]
    fn server_harness_keeps_line_numbers() {
        let harness = harness_source("--!strict\nprint(1)\nerror(\"boom\")", Side::Server, false);
        let lines: Vec<&str> = harness.lines().collect();
        assert!(lines[0].contains("PlayerAdded:Wait()"));
        assert!(lines[0].ends_with("--!strict"));
        assert_eq!(lines[1], "print(1)");
        assert_eq!(lines[2], "error(\"boom\")");
        assert!(harness.contains("StudioTestService\"):EndTest("));
        assert!(harness.contains("\"evi:error\\n\""));

        let server_only = harness_source("--!strict\nprint(1)", Side::Server, true);
        let lines: Vec<&str> = server_only.lines().collect();
        assert!(!lines[0].contains("PlayerAdded"));
        assert!(lines[0].ends_with("--!strict"));
        assert_eq!(lines[1], "print(1)");
    }

    #[test]
    fn client_harness_ships_the_script_in_a_local_script() {
        let source = "local t = {1, 2}\nprint(t[t[1]])";
        let harness = harness_source(source, Side::Client, false);
        assert!(harness.contains("Instance.new(\"LocalScript\")"));
        assert!(harness.contains("FireServer("));
        // The script contains `]]`, so the long string needs a level.
        assert!(harness.contains("script.Source = [=["));
        let body_start = harness.find("[=[").expect("long string") + 3;
        let body_end = harness.find("]=]").expect("long string end");
        let body = &harness[body_start..body_end];
        assert_eq!(body.lines().nth(1), Some("print(t[t[1]])"));
    }

    #[test]
    fn long_string_level_avoids_closing_early() {
        assert_eq!(long_string_level("print(1)"), "");
        assert_eq!(long_string_level("a]]b"), "=");
        assert_eq!(long_string_level("a]]b]=]c"), "==");
    }

    #[test]
    fn renames_chunks_to_the_script_file() {
        assert_eq!(
            rename_chunks("[Server] hi  —  harness:1", "check.luau"),
            "[Server] hi  —  check.luau:1"
        );
        assert_eq!(
            rename_chunks(
                "[Client] hi  —  Players.Player.PlayerGui.EviRunScript:2",
                "check.luau"
            ),
            "[Client] hi  —  check.luau:2"
        );
    }

    #[test]
    fn run_args_use_no_render_by_default() {
        let options = RunOptions {
            place: PathBuf::from("build/game.rbxl"),
            script: PathBuf::from("scripts/check.luau"),
            side: Side::Client,
            timeout: 30.0,
            render: false,
            server_only: false,
            simulated_fps: None,
            verbose: false,
        };
        let args = run_args(
            &options,
            Path::new("/tmp/run.luau"),
            Path::new("/tmp/r.json"),
        );
        assert_eq!(args[0], "build/game.rbxl");
        assert!(args.contains(&"--play-only".to_string()));
        assert!(args.contains(&"--no-render".to_string()));
        assert!(!args.contains(&"--headless".to_string()));
        let luau = args.iter().position(|arg| arg == "--luau").expect("--luau");
        assert_eq!(args[luau + 1], "server");
        assert_eq!(args[luau + 2], "/tmp/run.luau@0");

        let server_args = run_args(
            &RunOptions {
                server_only: true,
                simulated_fps: Some(30),
                ..options
            },
            Path::new("/tmp/run.luau"),
            Path::new("/tmp/r.json"),
        );
        assert!(server_args.contains(&"--no-ui".to_string()));
        assert!(server_args.contains(&"--play-multi".to_string()));
        assert!(!server_args.contains(&"--play-only".to_string()));
        assert!(!args.contains(&"--fixed-dt".to_string()));
        let clock = server_args.iter().position(|arg| arg == "--fixed-dt");
        assert_eq!(server_args[clock.expect("--fixed-dt") + 1], "30hz");
    }

    fn result(json: &str) -> RunResult {
        serde_json::from_str(json).expect("result json")
    }

    #[test]
    fn outcome_reads_rustudio_results() {
        let passed = result(r#"{"ended":"EndTest","end_test_value":"evi:ok","errors":0}"#);
        assert_eq!(outcome(&passed, "s.luau"), RunOutcome::Passed);

        let failed = result(
            r#"{"ended":"EndTest","end_test_value":"evi:error\nharness:3: boom","errors":1}"#,
        );
        assert_eq!(
            outcome(&failed, "s.luau"),
            RunOutcome::ScriptFailed("s.luau:3: boom".to_string())
        );

        let noisy = result(r#"{"ended":"EndTest","end_test_value":"evi:ok","errors":2}"#);
        assert_eq!(outcome(&noisy, "s.luau"), RunOutcome::OutputErrors(2));

        let custom = result(r#"{"ended":"EndTest","end_test_value":"3 passed","errors":0}"#);
        assert_eq!(
            outcome(&custom, "s.luau"),
            RunOutcome::EndedByScript("3 passed".to_string())
        );

        let timed_out = result(r#"{"ended":"seconds","end_test_value":null,"errors":0}"#);
        assert_eq!(outcome(&timed_out, "s.luau"), RunOutcome::TimedOut);
    }

    #[test]
    fn notes_when_marks_come_out() {
        let log = "Opened\n[Warn] [Server] evi:mark 1  —  harness:1\n[Warn] evi:mark x\n\
                   [Warn] [Server] evi:mark 12";
        let (text, marks) = watch(log.as_bytes(), |_, _| panic!("nothing live")).unwrap();
        assert_eq!(text, log.as_bytes());
        assert_eq!(marks.keys().copied().collect::<Vec<_>>(), [1, 12]);
    }

    #[test]
    fn passes_on_live_lines_with_the_marks_before_them() {
        let log = "[Warn] [Server] evi:mark 1  —  harness:1\n[Warn] [Server] careful\n\
                   [Warn] [Server] evi:live {\"a — b\":1}  —  harness:1\n\
                   [Warn] [Server] evi:mark 2\n";
        let mut live = Vec::new();
        let (text, _) = watch(log.as_bytes(), |line, marks| {
            live.push((line.to_string(), marks.len()));
        })
        .unwrap();
        assert_eq!(live, [("{\"a — b\":1}".to_string(), 1)]);
        let text = String::from_utf8(text).unwrap();
        assert!(!text.contains("evi:live") && text.contains("careful"));
    }

    #[test]
    fn hides_rustudio_status_lines_unless_verbose() {
        let status = OutputLine {
            level: "info".to_string(),
            text: "Physics solver: studio".to_string(),
        };
        let print = OutputLine {
            level: "info".to_string(),
            text: "[Server] hello  —  harness:1".to_string(),
        };
        let warning = OutputLine {
            level: "warning".to_string(),
            text: "careful".to_string(),
        };
        assert_eq!(visible_line(&status, false), None);
        assert_eq!(visible_line(&status, true), Some("Physics solver: studio"));
        assert!(visible_line(&print, false).is_some());
        assert!(visible_line(&warning, false).is_some());
    }
}
