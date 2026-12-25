//! Coverage for `evi test`, after the system in jest-roblox-cli
//! (<https://github.com/christopher-buss/jest-roblox-cli>): count hits in an
//! instrumented copy of the project's modules, then report them against the
//! original source in Istanbul's terms.

pub mod instrument;
pub mod report;

use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use anyhow::{Context, Result, bail};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use rbx_dom_weak::types::Ref;
use serde::Deserialize;

use crate::config::CoverageConfig;
use crate::diagnostics::{Severity, emit_message};
use crate::testing::coverage::instrument::{Sites, find_sites, instrument};
use crate::testing::jest;
use crate::testing::place::{self, Place};

/// Hit counts of one file, as the runner reports them. Luau numbers, so whole
/// floats are possible in JSON.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Hits {
    pub s: Vec<f64>,
    pub f: Vec<f64>,
    pub b: Vec<Vec<f64>>,
}

/// One file's countable places together with how often each was hit.
#[derive(Debug, Clone)]
pub struct FileCoverage {
    pub sites: Sites,
    pub statements: Vec<u64>,
    pub functions: Vec<u64>,
    pub branches: Vec<Vec<u64>>,
}

/// Coverage per source file.
pub type Coverage = BTreeMap<String, FileCoverage>;

impl FileCoverage {
    fn new(sites: Sites, hits: &Hits) -> Self {
        let count = |hits: Option<&f64>| hits.map_or(0, |hits| *hits as u64);
        Self {
            statements: (0..sites.statements.len())
                .map(|i| count(hits.s.get(i)))
                .collect(),
            functions: (0..sites.functions.len())
                .map(|i| count(hits.f.get(i)))
                .collect(),
            branches: sites
                .branches
                .iter()
                .enumerate()
                .map(|(i, branch)| {
                    let arms = hits.b.get(i);
                    (0..branch.arms.len())
                        .map(|arm| count(arms.and_then(|arms| arms.get(arm))))
                        .collect()
                })
                .collect(),
            sites,
        }
    }

    /// Hits per line, by the statements that start on it. A line with several
    /// takes the highest count, as Istanbul does.
    pub fn lines(&self) -> BTreeMap<u32, u64> {
        let mut lines = BTreeMap::new();
        for (span, hits) in self.sites.statements.iter().zip(&self.statements) {
            let line = lines.entry(span.start.line + 1).or_insert(0);
            *line = (*line).max(*hits);
        }
        lines
    }
}

/// Which files coverage looks at.
struct Universe {
    roots: Vec<String>,
    include: Option<GlobSet>,
    exclude: GlobSet,
}

impl Universe {
    fn new(config: &CoverageConfig, src_dirs: &[impl AsRef<Path>]) -> Result<Self> {
        let cwd = std::env::current_dir().and_then(|dir| dir.canonicalize())?;
        Ok(Self {
            roots: src_dirs
                .iter()
                .map(|dir| place::short_path(dir.as_ref(), &cwd))
                .collect(),
            include: if config.include.is_empty() {
                None
            } else {
                Some(globs(&config.include, "test.coverage.include")?)
            },
            exclude: globs(&config.exclude, "test.coverage.exclude")?,
        })
    }

    fn contains(&self, path: &str) -> bool {
        let in_roots = self.roots.iter().any(|root| {
            root.is_empty()
                || path
                    .strip_prefix(root.as_str())
                    .is_some_and(|rest| rest.starts_with('/'))
        });
        if !in_roots || is_test(path) || jest::is_dependency(path) || self.exclude.is_match(path) {
            return false;
        }
        match &self.include {
            Some(include) => include.is_match(path),
            // Jest can't require these, so they would only ever read 0%.
            None => !is_entry_script(path),
        }
    }
}

pub fn globs(patterns: &[String], option: &str) -> Result<GlobSet> {
    let mut set = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .with_context(|| format!("invalid glob in {option}"))?;
        set.add(glob);
    }
    Ok(set.build()?)
}

/// `Hello.spec` for `src/Hello.spec.luau`.
fn stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.strip_suffix(".luau")
        .or_else(|| name.strip_suffix(".lua"))
        .unwrap_or(name)
}

/// Whether a file holds tests or belongs to them.
fn is_test(path: &str) -> bool {
    let stem = stem(path);
    [".spec", ".test", ".snap"]
        .iter()
        .any(|suffix| stem.ends_with(suffix))
        || matches!(stem, "jest.config" | "spec" | "test")
        || path
            .split('/')
            .any(|segment| matches!(segment, "__tests__" | "__snapshots__" | "__mocks__"))
}

fn is_entry_script(path: &str) -> bool {
    let stem = stem(path);
    stem.ends_with(".server") || stem.ends_with(".client")
}

/// The files a run counts, kept until its hits come back.
pub struct Instrumented {
    files: BTreeMap<String, Sites>,
    /// Report files that no test loaded, too.
    report_all: bool,
}

/// Add counters to every file of the place that coverage looks at.
pub fn instrument_place(
    place: &mut Place,
    config: &CoverageConfig,
    src_dirs: &[impl AsRef<Path>],
) -> Result<Instrumented> {
    let universe = Universe::new(config, src_dirs)?;
    let targets: Vec<(String, Ref)> = place
        .files()
        .filter(|(path, _)| universe.contains(path))
        .map(|(path, id)| (path.to_string(), id))
        .collect();
    if targets.is_empty() {
        // An empty report would pass every threshold.
        bail!(
            "coverage has no files to look at. Check project.src_dirs, test.coverage.include \
             and test.coverage.exclude in evi.toml"
        );
    }

    let results = crate::parallel::map(&targets, |(path, id)| {
        let source = place::source(place.get(*id));
        match find_sites(source) {
            Ok(sites) => {
                let instrumented = instrument(source, path, &sites);
                Ok((*id, path.clone(), sites, instrumented))
            }
            Err(errors) => {
                let error = &errors[0];
                Err(format!(
                    "no coverage for {path}: {}:{}: {}",
                    error.position.line + 1,
                    error.position.column + 1,
                    error.message
                ))
            }
        }
    });

    let mut files = BTreeMap::new();
    for result in results {
        match result {
            Ok((id, path, sites, instrumented)) => {
                place.set_property(id, "Source", instrumented);
                files.insert(path, sites);
            }
            Err(warning) => {
                // Jest reports the error itself if a test loads the file.
                emit_message(Severity::Warning, warning);
            }
        }
    }
    Ok(Instrumented {
        files,
        report_all: universe.include.is_some(),
    })
}

impl Instrumented {
    /// Combine the counted places with the hits of a run.
    pub fn finish(self, hits: &HashMap<String, Hits>) -> Coverage {
        let none = Hits::default();
        let coverage: Coverage = self
            .files
            .into_iter()
            .filter_map(|(path, sites)| {
                let hits = match hits.get(&path) {
                    Some(hits) => hits,
                    None if self.report_all => &none,
                    None => return None,
                };
                Some((path, FileCoverage::new(sites, hits)))
            })
            .collect();
        if coverage.is_empty() {
            emit_message(
                Severity::Warning,
                "the tests loaded none of the files that coverage looks at",
            );
        }
        coverage
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn universe(include: &[&str], exclude: &[&str]) -> Universe {
        let strings = |globs: &[&str]| globs.iter().map(|glob| glob.to_string()).collect();
        let config = CoverageConfig {
            include: strings(include),
            exclude: strings(exclude),
            ..CoverageConfig::default()
        };
        Universe::new(&config, &["src"]).expect("universe")
    }

    #[test]
    fn default_universe_is_the_projects_modules() {
        let universe = universe(&[], &["src/generated/**"]);
        assert!(universe.contains("src/shared/stats.luau"));
        assert!(universe.contains("src/shared/fishes/init.luau"));
        for path in [
            "Packages/_Index/evaera_promise@4.0.0/promise/lib/init.lua",
            "srcs/a.luau",
            "src/shared/stats.spec.luau",
            "src/shared/__tests__/helpers.luau",
            "src/shared/__snapshots__/stats.spec.snap.luau",
            "src/jest.config.luau",
            "src/server/init.server.luau",
            "src/generated/remotes.luau",
        ] {
            assert!(!universe.contains(path), "{path}");
        }
    }

    #[test]
    fn include_list_decides_alone_which_files_count() {
        let universe = universe(&["src/server/**"], &[]);
        assert!(universe.contains("src/server/init.server.luau"));
        assert!(!universe.contains("src/shared/stats.luau"));
        assert!(!universe.contains("src/server/round.spec.luau"));
    }

    #[test]
    fn unloaded_files_count_only_with_an_include_list() {
        let sites = find_sites("return 1\n").expect("sites");
        let instrumented = |report_all| Instrumented {
            files: BTreeMap::from([("src/a.luau".to_string(), sites.clone())]),
            report_all,
        };
        assert!(instrumented(false).finish(&HashMap::new()).is_empty());
        let coverage = instrumented(true).finish(&HashMap::new());
        assert_eq!(coverage["src/a.luau"].statements, [0]);
    }
}
