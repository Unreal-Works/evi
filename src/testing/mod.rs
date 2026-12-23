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

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Instant;

use anyhow::{Context, Result, anyhow, bail};

use crate::commands;
use crate::config::EviConfig;
use crate::diagnostics::{Severity, emit_message};
use crate::rustudio::{self, RunOptions, RunOutcome, Side};
use crate::testing::jest::{Choice, RunnerOptions};
use crate::testing::output::Timing;
use crate::testing::place::Place;
use crate::testing::results::{Report, Results};
use crate::tools::ToolExitError;

const RUNNER: &str = include_str!("runner.luau");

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
    if !settings.run_scripts {
        jest::disable_scripts(&mut place);
    }
    let jest = jest::install(&mut place, &choice, &settings.jest_path)?;
    let options = RunnerOptions {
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
    };
    jest::add_support(&mut place, jest, &options)?;
    if style::Style::stderr().color {
        jest::enable_colors(&mut place);
    }
    let names = place.files_by_full_name();
    let place_path = work_dir.0.join("test.rbxl");
    place.save(&place_path)?;

    let build = started.elapsed();
    let mut run = rustudio::run_source(
        &config.rustudio,
        &RunOptions {
            place: place_path,
            script: PathBuf::from("evi test"),
            side: Side::Server,
            timeout: settings.timeout + script_timeout + TIMEOUT_GRACE,
            render: false,
            verbose: args.verbose,
        },
        RUNNER,
    )?;
    let rustudio = started.elapsed() - build;
    run.map_output(output::clean_output);
    let report = match &run.outcome {
        RunOutcome::EndedByScript(value) => serde_json::from_str(value)
            .context("a test ended the run early with StudioTestService:EndTest"),
        RunOutcome::ScriptFailed(message) => Err(anyhow!("the test runner failed: {message}")),
        RunOutcome::TimedOut => Err(timed_out(settings.timeout, "")),
        RunOutcome::Passed | RunOutcome::OutputErrors(_) => {
            Err(anyhow!("the test runner ended without results"))
        }
    };
    let has_results = matches!(report, Ok(Report::Results(_)));
    output::print_game_output(run.output(args.verbose).filter(|(_, text)| {
        // The results say which test it was.
        args.verbose || !has_results || !output::is_stopped_test(text)
    }));
    let report = report?;
    let results = match report {
        Report::Results(results) => results,
        Report::Error(message) => bail!("Jest could not run: {}", style::strip_ansi(&message)),
        Report::TimedOut(running) => {
            return Err(timed_out(settings.timeout, &format!(": {running}")));
        }
    };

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

/// Build the project into `work_dir`, leaving its normal build output alone.
fn build_place(
    config: &EviConfig,
    project: Option<&Path>,
    work_dir: &Path,
    verbose: bool,
) -> Result<Place> {
    let built = work_dir.join("built.rbxl");
    let sourcemap = work_dir.join("sourcemap.json");
    commands::quietly(verbose, || {
        commands::build(config, project, Some(&built), &[])?;
        commands::full_sourcemap(config, project, &sourcemap)
    })?;
    let mut place = Place::open(&built)?;
    if place.dom.root().children().is_empty() {
        bail!("the project builds an empty place, so there is nothing to test");
    }
    place.attach_sourcemap(&sourcemap)?;
    Ok(place)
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
}
