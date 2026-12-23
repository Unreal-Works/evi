//! Temporary sourcemaps for the language server, one for each project.
//!
//! Like `evi analyze`, the server neither reads nor writes the `sourcemap.json` of
//! a project: it may be out of date, and other tools may be writing it.

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use anyhow::{Context, Result, bail};

use crate::lsp::discovery::DiscoveredProject;

/// How many projects to work on at once.
const PARALLEL: usize = 8;

#[derive(Clone)]
pub struct Sourcemaps {
    exe: PathBuf,
    dir: PathBuf,
}

impl Sourcemaps {
    pub fn new(exe: PathBuf, dir: PathBuf) -> Self {
        Self { exe, dir }
    }

    /// Where the sourcemap of `project` is, if it could be made.
    pub fn path(&self, project: &DiscoveredProject) -> PathBuf {
        let mut hasher = DefaultHasher::new();
        project.root_uri.hash(&mut hasher);
        self.dir.join(format!("{:016x}.json", hasher.finish()))
    }

    /// Bring the sourcemaps of `projects` up to date. One that can't be made, such as
    /// while its project file has a mistake, stays as it was.
    pub fn update(&self, projects: &[DiscoveredProject]) {
        for projects in projects.chunks(PARALLEL) {
            thread::scope(|scope| {
                for project in projects {
                    scope.spawn(move || match self.generate(project) {
                        Ok(()) => tracing::debug!(project = %project.name, "updated sourcemap"),
                        Err(err) => tracing::warn!(
                            project = %project.name,
                            "failed to generate sourcemap: {err:#}"
                        ),
                    });
                }
            });
        }
    }

    fn generate(&self, project: &DiscoveredProject) -> Result<()> {
        let output = self.path(project);
        // The server may be reading the last one.
        let partial = output.with_extension("tmp");
        self.run_rojo(&project.project_file, &partial)?;
        crate::commands::describe_injected(&partial, &project.jest_path);
        fs::rename(&partial, &output)
            .with_context(|| format!("failed to write {}", output.display()))
    }

    fn run_rojo(&self, project_file: &Path, output: &Path) -> Result<()> {
        let status = Command::new(&self.exe)
            .args(["tool", "rojo", "sourcemap"])
            .arg(project_file)
            .arg("-o")
            .arg(output)
            .args(["--include-non-scripts", "--absolute"])
            .env(crate::launcher::SKIP_ENV, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .status()
            .context("failed to start Rojo")?;
        if !status.success() {
            bail!("Rojo stopped with {status}");
        }
        Ok(())
    }
}
