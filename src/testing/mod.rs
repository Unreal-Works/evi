//! `evi test`: runs the project's Jest suites in a headless Rustudio.
//!
//! evi builds the project into a temporary place, puts Jest and a small runner
//! into that copy, plays it, and reports the results against the project's own
//! files.

pub mod coverage;
mod highlight;
pub mod jest;
mod output;
pub mod place;
mod results;
pub mod style;

use std::collections::HashMap;
use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};

use crate::commands;
use crate::config::EviConfig;
use crate::diagnostics::{Severity, emit_message};
use crate::rustudio::{self, RunOptions, RunOutcome, ScriptRun, Side};
use crate::testing::jest::{Choice, RunnerOptions};
use crate::testing::output::Timing;
use crate::testing::place::Place;
use crate::testing::results::{Report, Results};
use crate::tools::ToolExitError;

const RUNNER: &str = include_str!("runner.luau");

/// Minimum number of test files before automatic sharding spawns extra
/// Rustudio workers. Below this, extra process startup outweighs parallelism.
const AUTO_SHARD_MIN_FILES: usize = 6;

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
    };
    let support = jest::add_support(
        &mut place,
        jest,
        &mut options,
        !settings.run_scripts,
        style::Style::stderr().color,
    )?;
    let shards = if support.has_custom_configs || !support.search_source_hooked {
        None
    } else {
        plan_shards(&place, &args.filters, settings.workers)?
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
        server_only: !settings.run_scripts,
        verbose: args.verbose,
    };
    let workers = shards.as_ref().map_or(1, Vec::len);
    let results = run_workers(
        config,
        &run_options,
        shards.as_deref(),
        &file_order,
        settings.timeout,
        args.verbose,
    )?;
    let rustudio = started.elapsed() - build;

    save_snapshots(&results, &place)?;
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
    output::print(&results, &names, args.verbose, timing);

    let mut failed = !results.passed();
    if let Some(instrumented) = instrumented {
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

fn run_workers(
    config: &EviConfig,
    options: &RunOptions,
    shards: Option<&[Vec<String>]>,
    file_order: &HashMap<String, usize>,
    timeout: f32,
    verbose: bool,
) -> Result<Results> {
    let Some(shards) = shards else {
        let run = rustudio::run_source(&config.rustudio, options, RUNNER)?;
        return finish_worker(run, timeout, verbose);
    };

    tracing::debug!(workers = shards.len(), "running test shards in parallel");
    let runs: Vec<Result<ScriptRun>> = thread::scope(|scope| {
        let handles: Vec<_> = shards
            .iter()
            .map(|shard| {
                let source = shard_runner(shard);
                scope.spawn(move || rustudio::run_source(&config.rustudio, options, &source))
            })
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .map_err(|_| anyhow!("a test worker panicked"))?
            })
            .collect()
    });

    let mut parts = Vec::with_capacity(runs.len());
    let mut first_error = None;
    for run in runs {
        match run.and_then(|run| finish_worker(run, timeout, verbose)) {
            Ok(results) => parts.push(results),
            Err(err) => {
                if first_error.is_none() {
                    first_error = Some(err);
                }
            }
        }
    }
    if let Some(err) = first_error {
        return Err(err);
    }
    Ok(Results::merge(parts, file_order))
}

fn finish_worker(mut run: ScriptRun, timeout: f32, verbose: bool) -> Result<Results> {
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
    output::print_game_output(run.output(verbose).filter(|(_, text)| {
        // The results say which test it was.
        verbose || !has_results || !output::is_stopped_test(text)
    }));
    match report? {
        Report::Results(results) => Ok(results),
        Report::Error(message) => bail!("Jest could not run: {}", style::strip_ansi(&message)),
        Report::TimedOut(running) => Err(timed_out(timeout, &format!(": {running}"))),
    }
}

fn shard_runner(shard: &[String]) -> String {
    let mut out = String::from("_G.__EVI_TEST_SHARD = {");
    for path in shard {
        let escaped = serde_json::to_string(path).expect("path serializes as JSON string");
        out.push('[');
        out.push_str(&escaped);
        out.push_str("]=true,");
    }
    out.push_str("}\n");
    out.push_str(RUNNER);
    out
}

/// Split default-config test files across workers balanced by file size.
/// Returns `None` when a single worker should run everything.
fn plan_shards(
    place: &Place,
    filters: &[String],
    requested_workers: Option<usize>,
) -> Result<Option<Vec<Vec<String>>>> {
    if requested_workers == Some(1) {
        return Ok(None);
    }
    let Some(candidates) = candidate_test_files(place, filters)? else {
        return Ok(None);
    };
    let workers = choose_worker_count(candidates.len(), requested_workers);
    if workers <= 1 {
        return Ok(None);
    }
    Ok(Some(balance_shards(candidates, workers)))
}

fn choose_worker_count(file_count: usize, requested_workers: Option<usize>) -> usize {
    if file_count <= 1 {
        return 1;
    }
    if let Some(requested) = requested_workers {
        return requested.min(file_count).max(1);
    }
    if file_count < AUTO_SHARD_MIN_FILES {
        return 1;
    }
    let available = thread::available_parallelism()
        .map_or(1, |count| count.get())
        .min(AUTO_MAX_WORKERS);
    file_count
        .div_ceil(AUTO_FILES_PER_WORKER)
        .min(available)
        .max(1)
}

/// Assign heavier test files first to whichever shard currently holds the
/// fewest bytes, keeping workers balanced.
fn balance_shards(mut files: Vec<(String, usize)>, workers: usize) -> Vec<Vec<String>> {
    files.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut loads = vec![0usize; workers];
    let mut shards: Vec<Vec<String>> = vec![Vec::new(); workers];
    for (path, size) in files {
        let index = (0..workers)
            .min_by_key(|&i| (loads[i], shards[i].len()))
            .expect("workers >= 1");
        loads[index] += size.max(1);
        shards[index].push(path);
    }
    shards.retain(|shard| !shard.is_empty());
    shards
}

/// Find candidate test files when using Jest's default matching rules.
/// Returns `None` if a CLI filter is a regex pattern rather than an existing
/// file or directory, since Jest evaluates arbitrary patterns itself.
fn candidate_test_files(place: &Place, filters: &[String]) -> Result<Option<Vec<(String, usize)>>> {
    enum PathFilter {
        All,
        File(String),
        Dir(String),
    }

    let path_filters = if filters.is_empty() {
        Vec::new()
    } else {
        let mut parsed = Vec::with_capacity(filters.len());
        let cwd = std::env::current_dir().and_then(|dir| dir.canonicalize())?;
        for filter in filters {
            let path = Path::new(filter);
            if !path.exists() {
                return Ok(None);
            }
            let short = place::short_path(path, &cwd);
            if short.is_empty() {
                parsed.push(PathFilter::All);
            } else if path.is_dir() {
                parsed.push(PathFilter::Dir(format!("{short}/")));
            } else {
                parsed.push(PathFilter::File(short));
            }
        }
        parsed
    };

    let candidates = place
        .files()
        .filter(|(path, id)| {
            let instance = place.get(*id);
            instance.class.as_str() == "ModuleScript" && is_default_test_file(path)
        })
        .filter(|(path, _)| {
            path_filters.is_empty()
                || path_filters.iter().any(|filter| match filter {
                    PathFilter::All => true,
                    PathFilter::File(exact) => *path == exact,
                    PathFilter::Dir(prefix) => path.starts_with(prefix),
                })
        })
        .map(|(path, id)| (path.to_string(), place::source(place.get(id)).len()))
        .collect();
    Ok(Some(candidates))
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
    fn balance_shards_spreads_heavier_files_evenly() {
        let shards = balance_shards(
            vec![
                ("a.spec.luau".into(), 100),
                ("b.spec.luau".into(), 1000),
                ("c.spec.luau".into(), 500),
                ("d.spec.luau".into(), 600),
            ],
            2,
        );
        assert_eq!(shards.len(), 2);
        // 1000 + 100 = 1100 vs 600 + 500 = 1100.
        assert_eq!(shards[0], ["b.spec.luau", "a.spec.luau"]);
        assert_eq!(shards[1], ["d.spec.luau", "c.spec.luau"]);
    }

    #[test]
    fn worker_count_respects_explicit_override_and_auto_threshold() {
        assert_eq!(choose_worker_count(1, Some(4)), 1);
        assert_eq!(choose_worker_count(3, Some(4)), 3);
        assert_eq!(choose_worker_count(3, Some(2)), 2);
        assert_eq!(choose_worker_count(3, None), 1);
        assert_eq!(choose_worker_count(5, None), 1);
    }
}
