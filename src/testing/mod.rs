//! `evi test`: runs the project's Jest suites in a headless Rustudio.
//!
//! evi builds the project into a temporary place, puts Jest and a small runner
//! into that copy, plays it, and reports the results against the project's own
//! files.

pub mod coverage;
mod highlight;
pub mod jest;
mod live;
mod output;
pub mod place;
mod results;
mod sandbox;
pub mod style;
mod times;

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};

use crate::commands;
use crate::config::EviConfig;
use crate::diagnostics::{Severity, emit_message};
use crate::rustudio::{self, Crash, RunOptions, RunOutcome, ScriptRun, Side};
use crate::testing::jest::{Choice, RunnerOptions};
use crate::testing::live::Live;
use crate::testing::output::Timing;
use crate::testing::place::Place;
use crate::testing::results::{Report, Results};
use crate::testing::times::{SplitFile, Times};
use crate::tools::ToolExitError;

const RUNNER: &str = include_str!("runner.luau");

/// Minimum number of test files before evi splits them between several
/// Rustudio workers. Below this, extra process startup outweighs parallelism.
const AUTO_MIN_FILES: usize = 6;

/// Target number of test files per worker when choosing worker count automatically.
const AUTO_FILES_PER_WORKER: usize = 3;

/// Upper bound on automatic workers so high-core machines do not spawn
/// dozens of Rustudio processes unless explicitly requested.
const AUTO_MAX_WORKERS: usize = 8;

/// Seconds that the runner gets to report a timeout before Rustudio stops the
/// run, on top of how long a script can keep it waiting.
const TIMEOUT_GRACE: f32 = 5.0;

pub struct TestArgs {
    pub filters: Vec<String>,
    pub test_name_pattern: Option<String>,
    pub update_snapshot: bool,
    pub ci: bool,
    pub pass_with_no_tests: bool,
    pub project: Option<PathBuf>,
    pub verbose: bool,
}

/// Deletes the run's temporary files however the run ends.
pub struct WorkDir(pub PathBuf);

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn run(config: &EviConfig, args: &TestArgs) -> Result<()> {
    let settings = &config.test;
    if settings.timeout.is_nan() || settings.timeout <= 0.0 {
        bail!("the test timeout must be a positive number of seconds");
    }
    if settings.script_timeout.is_nan() || settings.script_timeout <= 0.0 {
        bail!("the script timeout must be a positive number of seconds");
    }
    if settings.workers == Some(0) {
        bail!("test.workers must be at least 1");
    }
    if settings.simulated_fps == Some(0) {
        bail!("test.simulated_fps must be at least 1");
    }
    let split = coverage::globs(&settings.split, "test.split")?;
    // The runner can't end the run while a script keeps it waiting.
    let script_timeout = settings.script_timeout.min(settings.timeout);
    // Fail before building when there is nothing to run the tests in.
    rustudio::discover(&config.rustudio)
        .context("evi test runs Jest in Rustudio, which has to be installed")?;

    let started = Instant::now();
    output::print_header(settings.coverage.enabled);
    let work_dir = WorkDir(rustudio::scratch_dir()?);
    let mut place = build_place(config, args.project.as_deref(), &work_dir.0, args.verbose)?;

    let choice = match Choice::parse(settings.jest.as_deref()) {
        Choice::File(path) if jest::needs_build(&path) => {
            let model = work_dir.0.join("jest.rbxm");
            commands::build_without_aliases(config, Some(&path), Some(&model), &[])
                .with_context(|| format!("test.jest: failed to build {}", path.display()))?;
            Choice::File(model)
        }
        choice => choice,
    };
    let instrumented = settings
        .coverage
        .enabled
        .then(|| {
            coverage::instrument_place(&mut place, &settings.coverage, &config.project.src_dirs)
        })
        .transpose()?;
    let jest = jest::install(&mut place, &choice, &settings.jest_path)?;
    let mut times = Times::load(settings.coverage.enabled, settings.simulated_fps.is_some());
    let mut options = RunnerOptions {
        test_name_pattern: args
            .test_name_pattern
            .as_ref()
            .map(|pattern| any_of(std::slice::from_ref(pattern))),
        test_path_pattern: if args.filters.is_empty() {
            None
        } else {
            let patterns: Vec<_> = args
                .filters
                .iter()
                .map(|filter| path_pattern(filter))
                .collect::<Result<_>>()?;
            Some(any_of(&patterns))
        },
        update_snapshot: args.update_snapshot,
        ci: args.ci,
        timeout: settings.timeout,
        script_timeout,
        skip_dependencies: false,
        times: times.files().clone(),
        time_per_byte: times.per_byte(&place),
        // Sharing a file is for all of its tests, and evi doesn't know which of them
        // match a pattern.
        split: if args.test_name_pattern.is_none() {
            place
                .files()
                .filter(|(path, _)| split.is_match(path))
                .map(|(path, _)| (path.to_string(), times.split(path)))
                .collect()
        } else {
            BTreeMap::new()
        },
        simulated: settings.simulated_fps.is_some(),
    };
    let support = jest::add_support(
        &mut place,
        jest,
        &mut options,
        !settings.run_scripts,
        style::Style::stderr().color,
    )?;
    let workers = if support.can_split {
        let count = count_test_files(
            &place,
            &args.filters,
            support.has_custom_configs,
            &times,
            &options.split,
        )?;
        choose_worker_count(count, settings.workers)
    } else {
        1
    };
    let file_order: HashMap<String, usize> = place
        .files()
        .enumerate()
        .map(|(index, (path, _))| (path.to_string(), index))
        .collect();
    let names = place.files_by_full_name();
    let place_path = work_dir.0.join("test.rbxl");
    place.save(&place_path)?;

    let build = started.elapsed();
    let run_options = RunOptions {
        place: place_path,
        script: PathBuf::from("evi test"),
        side: Side::Server,
        timeout: settings.timeout + script_timeout + TIMEOUT_GRACE,
        render: false,
        server_only: !settings.player.unwrap_or(settings.run_scripts),
        simulated_fps: settings.simulated_fps,
        verbose: args.verbose,
    };
    let live = Live::new(workers, args.verbose, started);
    let (results, problems, game_output) = run_workers(
        config,
        &run_options,
        workers,
        &file_order,
        settings.timeout,
        args.update_snapshot,
        &live,
    );
    let rustudio = started.elapsed() - build;
    let listed = live.finish(&results);
    if !game_output.is_empty() {
        if listed {
            println!();
        }
        output::print_game_output(&game_output);
    }

    // Without a worker's results, a file that it had a part of looks shorter than it is.
    if args.test_name_pattern.is_none() && problems.is_empty() {
        times.update(&results, &place);
    }
    save_snapshots(&results, &place)?;
    if results.files.is_empty() && !problems.is_empty() {
        bail!("{}", problems.join("\n"));
    }
    if results.files.is_empty() && args.pass_with_no_tests {
        println!("No tests found");
        return Ok(());
    }
    if results.files.is_empty() {
        if args.filters.is_empty() {
            bail!(
                "no tests found. Jest looks for *.spec.luau and *.test.luau modules, and for \
                 modules in __tests__, unless a jest.config.luau says otherwise"
            );
        }
        bail!("no test file matches {}", args.filters.join(", "));
    }
    let timing = Timing {
        total: started.elapsed(),
        build,
        rustudio,
        workers,
    };
    output::print(&results, &names, timing);

    let mut failed = !results.passed();
    // The other workers got through their tests.
    for problem in &problems {
        emit_message(Severity::Error, problem);
        failed = true;
    }
    // Without all of the tests, the numbers would be too low.
    if let Some(instrumented) = instrumented.filter(|_| problems.is_empty()) {
        let coverage = instrumented.finish(&results.coverage);
        let text = coverage::report::write(&coverage, &settings.coverage, &style::Style::stdout())?;
        if !text.is_empty() {
            print!("\n{text}");
            let _ = io::stdout().flush();
        }
        for failure in coverage::report::threshold_failures(&coverage, &settings.coverage.threshold)
        {
            emit_message(Severity::Error, failure);
            failed = true;
        }
    }
    if failed {
        return Err(ToolExitError {
            tool: "test",
            code: 1,
        }
        .into());
    }
    Ok(())
}

fn timed_out(seconds: f32, running: &str) -> anyhow::Error {
    anyhow!(
        "the tests did not finish within {seconds} seconds of Play{running}. Raise test.timeout \
         or pass --timeout"
    )
}

/// Build the project into memory when using built-in Rojo, falling back to
/// intermediate files in `work_dir` when a custom Rojo binary or extra args
/// are configured.
fn build_place(
    config: &EviConfig,
    project: Option<&Path>,
    work_dir: &Path,
    verbose: bool,
) -> Result<Place> {
    if !config.tools.rojo.enabled {
        bail!("tool 'rojo' is disabled in evi.toml");
    }
    let place = if config.tools.rojo.bin.is_none() && config.tools.rojo.args.is_empty() {
        let project_root = std::env::current_dir().context("failed to get working directory")?;
        let alias_hook = crate::aliases::tree_hook(
            project_root,
            config.project.src_dirs.clone(),
            config.configured_aliases(),
        );
        let project_path = project.unwrap_or(&config.project.rojo_project);
        commands::quietly(verbose, || {
            Place::build_in_memory(project_path, Some(alias_hook))
        })?
    } else {
        let built = work_dir.join("built.rbxl");
        let sourcemap = work_dir.join("sourcemap.json");
        commands::quietly(verbose, || {
            commands::build(config, project, Some(&built), &[])?;
            commands::full_sourcemap(config, project, &sourcemap)
        })?;
        let mut place = Place::open(&built)?;
        place.attach_sourcemap(&sourcemap)?;
        place
    };
    if place.dom.root().children().is_empty() {
        bail!("the project builds an empty place, so there is nothing to test");
    }
    Ok(place)
}

/// Lines of the game's Output with their level.
type GameOutput = Vec<(String, String)>;

/// Run the tests, and return the results together with what kept a worker from
/// having any, and what the game printed.
fn run_workers(
    config: &EviConfig,
    options: &RunOptions,
    workers: usize,
    file_order: &HashMap<String, usize>,
    timeout: f32,
    update_snapshot: bool,
    live: &Live,
) -> (Results, Vec<String>, GameOutput) {
    tracing::debug!(workers, "running tests");
    let runs: Vec<Result<ScriptRun>> = thread::scope(|scope| {
        let handles: Vec<_> = (1..=workers)
            .map(|index| {
                let source = worker_source(index, workers);
                scope.spawn(move || {
                    let on_live = |update: &str, marks: &_| live.update(index - 1, update, marks);
                    let run = rustudio::run_source(&config.rustudio, options, &source, on_live);
                    live.worker_over(index - 1);
                    run
                })
            })
            .collect();
        let (running, over) = mpsc::channel::<()>();
        scope.spawn(move || live.redraw_until(&over));
        let runs = handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .map_err(|_| anyhow!("a test worker panicked"))?
            })
            .collect();
        drop(running);
        runs
    });

    let mut parts = Vec::with_capacity(runs.len());
    let mut problems = Vec::new();
    let mut game_output = Vec::new();
    for (index, run) in runs.into_iter().enumerate() {
        match run.and_then(|run| finish_worker(run, timeout, options.verbose, &mut game_output)) {
            Ok(results) => parts.push(results),
            Err(err) => {
                // Workers tend to have the same problem.
                let problem = format!("{err:#}");
                if !problems.contains(&problem) {
                    problems.push(problem);
                }
                if let Some(crash) = err.downcast_ref::<Crash>() {
                    let lines = crash.log.lines();
                    game_output.extend(lines.map(|line| (String::new(), line.to_string())));
                }
                // It may have got through some of its files.
                let mut files = live.files_of(index);
                for file in &mut files {
                    // The text that Jest would have written is lost.
                    file.snapshots = None;
                }
                parts.push(Results {
                    files,
                    ..Results::default()
                });
            }
        }
    }
    let results = Results::merge(parts, file_order, update_snapshot, &mut problems);
    (results, problems, game_output)
}

/// The runner for one of several workers. Errors in it keep their line numbers.
fn worker_source(index: usize, workers: usize) -> String {
    if workers == 1 {
        return RUNNER.to_string();
    }
    format!("_G.__EVI_TEST_WORKER = {{ index = {index}, count = {workers} }} {RUNNER}")
}

fn finish_worker(
    mut run: ScriptRun,
    timeout: f32,
    verbose: bool,
    game_output: &mut GameOutput,
) -> Result<Results> {
    run.map_output(output::clean_output);
    let report = match &run.outcome {
        RunOutcome::EndedByScript(value) => serde_json::from_str(value)
            .context("a test ended the run early with StudioTestService:EndTest"),
        RunOutcome::ScriptFailed(message) => Err(anyhow!("the test runner failed: {message}")),
        RunOutcome::TimedOut => Err(timed_out(timeout, "")),
        RunOutcome::Passed | RunOutcome::OutputErrors(_) => {
            Err(anyhow!("the test runner ended without results"))
        }
    };
    let has_results = matches!(report, Ok(Report::Results(_)));
    game_output.extend(
        run.output(verbose)
            // The results say which test it was.
            .filter(|(_, text)| verbose || !has_results || !output::is_stopped_test(text))
            .map(|(level, text)| (level.to_string(), text)),
    );
    match report? {
        Report::Results(mut results) => {
            for file in &mut results.files {
                file.use_real_time(&run.marks);
            }
            Ok(results)
        }
        Report::Error(message) => bail!("Jest could not run: {}", style::strip_ansi(&message)),
        Report::TimedOut(running) => Err(timed_out(timeout, &format!(": {running}"))),
    }
}

/// How much there is to share out between workers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TestCount {
    files: usize,
    /// Like `files`, but with each block of a split file for itself.
    shares: usize,
}

/// `count` is what there seems to be, or `None` if only Jest can tell.
fn choose_worker_count(count: Option<TestCount>, requested: Option<usize>) -> usize {
    match (count, requested) {
        (Some(count), Some(requested)) => requested.min(count.shares).max(1),
        (None, Some(requested)) => requested,
        (None, None) => 1,
        (Some(TestCount { files, shares }), None) => {
            let most = if shares > files {
                // At least one file is worth a worker for each of its blocks.
                shares
            } else if files < AUTO_MIN_FILES {
                1
            } else {
                files.div_ceil(AUTO_FILES_PER_WORKER)
            };
            thread::available_parallelism()
                .map_or(1, |count| count.get())
                .min(AUTO_MAX_WORKERS)
                .min(most)
        }
    }
}

/// How many test files there are, to choose the number of workers. Which files
/// those are is up to Jest. Returns `None` if a filter is a regex pattern
/// rather than an existing file or directory, since Jest evaluates those.
fn count_test_files(
    place: &Place,
    filters: &[String],
    custom_configs: bool,
    times: &Times,
    split: &BTreeMap<String, SplitFile>,
) -> Result<Option<TestCount>> {
    enum PathFilter {
        All,
        File(String),
        Dir(String),
    }

    let cwd = std::env::current_dir().and_then(|dir| dir.canonicalize())?;
    let mut path_filters = Vec::with_capacity(filters.len());
    for filter in filters {
        let path = Path::new(filter);
        if !path.exists() {
            return Ok(None);
        }
        let short = place::short_path(path, &cwd);
        path_filters.push(if short.is_empty() {
            PathFilter::All
        } else if path.is_dir() {
            PathFilter::Dir(format!("{short}/"))
        } else {
            PathFilter::File(short)
        });
    }

    // A jest.config can look for other files. The last run shows which.
    let by_times = custom_configs && !times.files().is_empty();
    let matching = place
        .files()
        .filter(|(path, id)| {
            if by_times {
                times.files().contains_key(*path)
            } else {
                place.get(*id).class.as_str() == "ModuleScript" && is_default_test_file(path)
            }
        })
        .filter(|(path, _)| {
            path_filters.is_empty()
                || path_filters.iter().any(|filter| match filter {
                    PathFilter::All => true,
                    PathFilter::File(exact) => *path == exact,
                    PathFilter::Dir(prefix) => path.starts_with(prefix),
                })
        });
    let mut count = TestCount {
        files: 0,
        shares: 0,
    };
    for (path, _) in matching {
        count.files += 1;
        count.shares += split.get(path).map_or(1, |file| file.blocks.len().max(1));
    }
    // The first run with a jest.config may have more than it looks like.
    Ok((!custom_configs || by_times || count.files > 0).then_some(count))
}

/// Whether `path` matches Jest Roblox's default test discovery patterns
/// (`*.spec`, `*.test`, or inside `__tests__`, outside dependencies and
/// snapshots).
fn is_default_test_file(path: &str) -> bool {
    if jest::is_dependency(path) || path.split('/').any(|segment| segment == "__snapshots__") {
        return false;
    }
    if path.split('/').any(|segment| segment == "__tests__") {
        return true;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    let stem = name
        .strip_suffix(".luau")
        .or_else(|| name.strip_suffix(".lua"))
        .unwrap_or(name);
    stem.ends_with(".spec") || stem.ends_with(".test") || matches!(stem, "spec" | "test")
}

/// A pattern that matches what any of `patterns` does. Jest's regex library only
/// looks past the start of the text for the first of several alternatives,
/// unless they are in a group.
fn any_of(patterns: &[String]) -> String {
    format!("(?:{})", patterns.join("|"))
}

/// Turn a filter into the pattern Jest matches test paths with. An existing
/// file or directory means exactly that, anything else is a pattern already.
fn path_pattern(filter: &str) -> Result<String> {
    let path = Path::new(filter);
    if !path.exists() {
        return Ok(filter.to_string());
    }
    let cwd = std::env::current_dir().and_then(|dir| dir.canonicalize())?;
    let short = place::short_path(path, &cwd);
    if short.is_empty() {
        return Ok(".".to_string());
    }
    let mut pattern = String::from("^");
    for c in short.chars() {
        if !c.is_alphanumeric() && !matches!(c, '/' | '_' | ' ') {
            pattern.push('\\');
        }
        pattern.push(c);
    }
    pattern.push(if path.is_dir() { '/' } else { '$' });
    Ok(pattern)
}

/// Write the snapshot files that Jest changed. Only files in a `__snapshots__`
/// directory next to one of the place's own modules are touched.
fn save_snapshots(results: &Results, place: &Place) -> Result<()> {
    let is_snapshot = |path: &str| {
        let Some((directory, name)) = path.rsplit_once('/') else {
            return false;
        };
        let beside = directory.strip_suffix("__snapshots__").filter(|parent| {
            !parent.contains("..") && (parent.is_empty() || parent.ends_with('/'))
        });
        beside.is_some_and(|parent| {
            place.files().any(|(file, _)| {
                file.strip_prefix(parent)
                    .is_some_and(|rest| !rest.contains('/'))
            })
        }) && (name.ends_with(".snap.luau") || name.ends_with(".snap.lua"))
    };
    for (path, contents) in &results.written {
        if !is_snapshot(path) {
            bail!("Jest tried to write {path}, which is not a snapshot file of this project");
        }
        if let Some(parent) = Path::new(path).parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("failed to create {}", parent.display()))?;
        }
        fs::write(path, contents).with_context(|| format!("failed to write {path}"))?;
        tracing::debug!(path, "wrote snapshots");
    }
    for path in &results.removed {
        if is_snapshot(path) && place.file(path).is_some() {
            fs::remove_file(path).with_context(|| format!("failed to remove {path}"))?;
            tracing::debug!(path, "removed obsolete snapshots");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_that_exist_match_only_that_path() {
        assert_eq!(path_pattern("fishing|stats").unwrap(), "fishing|stats");
        assert_eq!(path_pattern("./src/main.rs").unwrap(), "^src/main\\.rs$");
        assert_eq!(path_pattern("src/testing").unwrap(), "^src/testing/");
        assert_eq!(any_of(&["a|b".into(), "c".into()]), "(?:a|b|c)");
    }

    #[test]
    fn default_test_file_matching_skips_deps_and_snapshots() {
        assert!(is_default_test_file("src/a.spec.luau"));
        assert!(is_default_test_file("src/a.test.lua"));
        assert!(is_default_test_file("src/__tests__/helper.luau"));
        assert!(!is_default_test_file("src/a.luau"));
        assert!(!is_default_test_file("src/jest.config.luau"));
        assert!(!is_default_test_file("src/__snapshots__/a.spec.snap.luau"));
        assert!(!is_default_test_file("Packages/_Index/pkg/a.spec.luau"));
    }

    #[test]
    fn worker_count_respects_explicit_override_and_auto_threshold() {
        let whole = |files| {
            Some(TestCount {
                files,
                shares: files,
            })
        };
        assert_eq!(choose_worker_count(whole(1), Some(4)), 1);
        assert_eq!(choose_worker_count(whole(3), Some(4)), 3);
        assert_eq!(choose_worker_count(whole(3), Some(2)), 2);
        assert_eq!(choose_worker_count(whole(0), Some(2)), 1);
        assert_eq!(choose_worker_count(whole(3), None), 1);
        assert_eq!(choose_worker_count(whole(5), None), 1);
        let one_split = Some(TestCount {
            files: 1,
            shares: 3,
        });
        assert_eq!(choose_worker_count(one_split, Some(4)), 3);
        let cores = thread::available_parallelism().map_or(1, |count| count.get());
        assert_eq!(choose_worker_count(one_split, None), cores.min(3));
        // Jest decides, so there could be any number of them.
        assert_eq!(choose_worker_count(None, None), 1);
        assert_eq!(choose_worker_count(None, Some(2)), 2);
    }
}
