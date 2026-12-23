//! Changes to files on disk: which ones the editor should report, and what they
//! leave to be done.

use std::collections::{BTreeSet, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::lsp::discovery::{DiscoveredProject, path_to_file_uri};

/// A burst of changes, like from switching branches, is over after this long.
const QUIET: Duration = Duration::from_millis(150);
/// Don't wait for the end of a burst longer than this.
const MAX_WAIT: Duration = Duration::from_secs(1);

/// What to catch up on once the files stop changing.
#[derive(Default)]
pub struct PendingChanges {
    /// Projects, by URI, whose sourcemap may be out of date.
    pub projects: HashSet<String>,
    /// An evi.toml or a project file changed.
    pub settings: bool,
    /// A file that isn't open in the editor changed.
    pub files: bool,
    /// The server has to start over, whatever else changed.
    pub restart: bool,
    first_and_last: Option<(Instant, Instant)>,
}

impl PendingChanges {
    /// Wait for more changes before acting on the ones so far.
    pub fn touch(&mut self) {
        let now = Instant::now();
        let first = self.first_and_last.map_or(now, |(first, _)| first);
        self.first_and_last = Some((first, now));
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.first_and_last
            .map(|(first, last)| (last + QUIET).min(first + MAX_WAIT))
    }
}

/// The files that evi wants to hear about on top of the scripts that luau-lsp asks
/// for: settings, and everything that Rojo puts into the game. That includes
/// folders, as editors may report only the folder when one is removed.
pub fn watchers<'a>(
    projects: impl IntoIterator<Item = &'a DiscoveredProject>,
    relative_patterns: bool,
) -> Vec<Value> {
    let mut watchers = vec![
        json!({ "globPattern": "**/evi.toml" }),
        json!({ "globPattern": "**/*.project.{json,jsonc}" }),
    ];
    let dirs: BTreeSet<PathBuf> = projects.into_iter().flat_map(game_dirs).collect();
    for dir in dirs {
        let uri = path_to_file_uri(&dir);
        watchers.push(if relative_patterns {
            json!({ "globPattern": { "baseUri": uri, "pattern": "**" } })
        } else {
            let dir = dir.to_string_lossy().replace('\\', "/");
            json!({ "globPattern": format!("{dir}/**") })
        });
    }
    watchers
}

/// The folders that end up in the game, or that aliases are made from.
fn game_dirs(project: &DiscoveredProject) -> BTreeSet<PathBuf> {
    let mut paths: Vec<PathBuf> = project
        .luau_lsp
        .src_dirs
        .iter()
        .map(|dir| project.root.join(dir))
        .collect();
    if let Some(tree) = fs::read_to_string(&project.project_file)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
    {
        let base = project.project_file.parent().unwrap_or(&project.root);
        collect_paths(&tree["tree"], base, &mut paths);
    }
    paths
        .into_iter()
        .filter(|path| !path.is_file())
        .map(|path| path.components().collect())
        .collect()
}

fn collect_paths(node: &Value, base: &Path, paths: &mut Vec<PathBuf>) {
    let Some(node) = node.as_object() else {
        return;
    };
    for (key, value) in node {
        if key == "$path" {
            let path = value.as_str().or_else(|| value["optional"].as_str());
            paths.extend(path.map(|path| base.join(path)));
        } else if !key.starts_with('$') {
            collect_paths(value, base, paths);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_paths_in_a_project_file() {
        let tree = json!({
            "$className": "DataModel",
            "ReplicatedStorage": {
                "$path": "src/shared",
                "Packages": { "$path": { "optional": "Packages" } }
            },
            "Workspace": { "$properties": { "$path": "no" } }
        });
        let mut paths = Vec::new();
        collect_paths(&tree, Path::new("game"), &mut paths);
        paths.sort();
        assert_eq!(
            paths,
            [Path::new("game/Packages"), Path::new("game/src/shared")]
        );
    }

    #[test]
    fn waits_for_a_burst_to_end_but_not_forever() {
        let mut changes = PendingChanges::default();
        assert!(changes.deadline().is_none());
        changes.touch();
        let first = changes.deadline().unwrap();
        changes.touch();
        assert!(changes.deadline().unwrap() >= first);

        let now = Instant::now();
        changes.first_and_last = Some((now, now + MAX_WAIT));
        assert_eq!(changes.deadline(), Some(now + MAX_WAIT));
    }
}
