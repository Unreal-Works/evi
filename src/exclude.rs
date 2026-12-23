//! Leaves development files out of places for players, as `[build]` in evi.toml
//! says.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use librojo::{AppliedPatchSet, PatchSet, PatchUpdate, RojoTree, TreeHook, apply_patch_set};
use rbx_dom_weak::types::Ref;
use rbx_dom_weak::ustr;

use crate::config::BuildConfig;
use crate::testing::place::{is_luau, is_script_class, short_path};

/// Where Wally installs dev-dependencies.
pub const DEV_PACKAGES: &str = "DevPackages";
/// How many files to name before only counting the rest.
const NAMED: usize = 3;

struct Exclusions {
    patterns: Patterns,
    project_root: PathBuf,
}

/// A hook that takes what `config` leaves out from the tree before `next` sees it.
pub fn tree_hook(config: &BuildConfig, project_root: &Path, next: TreeHook) -> Result<TreeHook> {
    let exclusions = Exclusions {
        patterns: Patterns::new(config)?,
        project_root: project_root
            .canonicalize()
            .unwrap_or_else(|_| project_root.to_path_buf()),
    };
    Ok(Arc::new(move |tree| {
        match (exclusions.apply(tree), next(tree)) {
            (Some(mut first), Some(second)) => {
                first.removed.extend(second.removed);
                first.added.extend(second.added);
                first.updated.extend(second.updated);
                Some(first)
            }
            (first, second) => first.or(second),
        }
    }))
}

/// As in .gitignore, a pattern without a slash matches at any depth, one that
/// matches a folder covers everything in it, `!` brings back what an earlier
/// pattern left out, and the last one that matches counts.
struct Patterns {
    globs: GlobSet,
    /// Whether each of the globs keeps files instead of leaving them out.
    keeps: Vec<bool>,
}

impl Patterns {
    fn new(config: &BuildConfig) -> Result<Self> {
        // First, so that the project's own patterns can bring some of it back.
        let dev_packages = (!config.dev_packages).then_some(DEV_PACKAGES);
        let own = config.exclude.iter().map(String::as_str);
        let mut globs = GlobSetBuilder::new();
        let mut keeps = Vec::new();
        for pattern in dev_packages.into_iter().chain(own) {
            let (keep, body) = match pattern.strip_prefix('!') {
                Some(body) => (true, body),
                // A name that starts with an exclamation mark.
                None if pattern.starts_with("\\!") => (false, &pattern[1..]),
                None => (false, pattern),
            };
            let path = body.strip_prefix("./").unwrap_or(body);
            let path = path.strip_suffix("/**").unwrap_or(path);
            let path = path.strip_suffix('/').unwrap_or(path);
            let path = if body.trim_end_matches('/').contains('/') {
                path.trim_start_matches('/').to_string()
            } else {
                format!("**/{path}")
            };
            for glob in [format!("{path}/**"), path] {
                let glob = GlobBuilder::new(&glob)
                    .literal_separator(true)
                    .build()
                    .with_context(|| format!("invalid glob \"{pattern}\" in build.exclude"))?;
                globs.add(glob);
                keeps.push(keep);
            }
        }
        Ok(Self {
            globs: globs.build()?,
            keeps,
        })
    }

    /// The last glob that matches a file.
    fn last_match(&self, file: &str) -> Option<usize> {
        self.globs.matches(file).into_iter().max()
    }

    fn bring_back(&self) -> bool {
        self.keeps.contains(&true)
    }
}

/// What to do to the tree.
#[derive(Default)]
struct Changes {
    patch_set: PatchSet,
    /// What is left out, for the user.
    files: BTreeSet<String>,
}

impl Changes {
    fn append(&mut self, mut other: Self) {
        let (ours, theirs) = (&mut self.patch_set, &mut other.patch_set);
        ours.removed_instances.append(&mut theirs.removed_instances);
        ours.updated_instances.append(&mut theirs.updated_instances);
        self.files.append(&mut other.files);
    }
}

impl Exclusions {
    fn apply(&self, tree: &mut RojoTree) -> Option<AppliedPatchSet> {
        let mut changes = Changes::default();
        // Whatever the patterns say, there has to be something left to build.
        for &id in tree.root().children() {
            self.visit(tree, id, None, &mut changes);
        }
        if changes.files.is_empty() {
            return None;
        }

        for file in &changes.files {
            tracing::debug!(%file, "left out of the build");
        }
        tracing::info!("left out {}", summary(&changes.files));
        Some(apply_patch_set(tree, changes.patch_set))
    }

    /// Collect what to change at an instance and below it. `outer` is the file or
    /// folder that is left out around it, if any. Returns whether the instance stays.
    fn visit(&self, tree: &RojoTree, id: Ref, outer: Option<&str>, changes: &mut Changes) -> bool {
        let Some(instance) = tree.get_instance(id) else {
            return false;
        };
        let paths = &instance.metadata().relevant_paths;
        let own = self.excluded(paths);
        // Without a file of its own that a pattern matches, it goes with its parent.
        let excluded = match &own {
            Some((file, true)) => Some(file.as_str()),
            Some((_, false)) => None,
            None => outer,
        };
        let Some(file) = excluded else {
            for &child in instance.children() {
                self.visit(tree, child, None, changes);
            }
            return true;
        };

        let mut below = Changes::default();
        let mut stays = false;
        if self.patterns.bring_back() {
            for &child in instance.children() {
                stays |= self.visit(tree, child, Some(file), &mut below);
            }
        }
        if !stays {
            changes.patch_set.removed_instances.push(id);
            changes.files.insert(file.to_string());
            return false;
        }
        // It has to hold what was brought back, but its own code is still left out.
        if is_script_class(instance.class_name().as_str()) {
            let properties = instance.properties().keys();
            below.patch_set.updated_instances.push(PatchUpdate {
                id,
                changed_name: None,
                changed_class_name: Some(ustr("Folder")),
                changed_properties: properties
                    .filter(|name| !matches!(name.as_str(), "Attributes" | "Tags"))
                    .map(|name| (*name, None))
                    .collect(),
                changed_metadata: None,
            });
            let script = paths.iter().find(|path| is_luau(path) && path.is_file());
            below.files.insert(match script {
                Some(script) => short_path(script, &self.project_root),
                None => file.to_string(),
            });
        }
        changes.append(below);
        true
    }

    /// The file or folder of an instance that the last matching pattern is about,
    /// and whether that one leaves it out.
    fn excluded(&self, paths: &[PathBuf]) -> Option<(String, bool)> {
        let mut last: Option<(usize, String)> = None;
        for path in paths {
            let file = short_path(path, &self.project_root);
            if is_metadata(&file) {
                continue;
            }
            // Rojo also lists files that would change the instance if they existed.
            if let Some(index) = self.patterns.last_match(&file)
                && last.as_ref().is_none_or(|(highest, _)| {
                    // The two globs of a pattern are next to each other.
                    index / 2 > highest / 2
                })
                && path.exists()
            {
                last = Some((index, file));
            }
        }
        last.map(|(index, file)| (file, !self.patterns.keeps[index]))
    }
}

fn is_metadata(file: &str) -> bool {
    file.ends_with(".meta.json") || file.ends_with(".meta.jsonc")
}

fn summary(files: &BTreeSet<String>) -> String {
    let named: Vec<_> = files.iter().take(NAMED).map(String::as_str).collect();
    let named = named.join(", ");
    match files.len().saturating_sub(NAMED) {
        0 => named,
        more => format!("{named} and {more} more"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches(exclude: &[&str], file: &str) -> bool {
        let config = BuildConfig {
            exclude: exclude.iter().map(ToString::to_string).collect(),
            ..BuildConfig::default()
        };
        let patterns = Patterns::new(&config).expect("patterns");
        patterns
            .last_match(file)
            .is_some_and(|index| !patterns.keeps[index])
    }

    #[test]
    fn only_dev_packages_are_left_out_by_default() {
        assert!(matches(&[], "DevPackages"));
        assert!(matches(&[], "DevPackages/_Index/jest/init.lua"));
        assert!(matches(&[], "game/DevPackages/Jest.lua"));
        assert!(!matches(&[], "Packages/Vide.lua"));
        assert!(!matches(&[], "src/client/Button.story.luau"));

        let config = BuildConfig {
            dev_packages: true,
            ..BuildConfig::default()
        };
        assert!(Patterns::new(&config).unwrap().globs.is_empty());
    }

    #[test]
    fn patterns_work_as_in_gitignore() {
        let story = "src/client/ui/Button.story.luau";
        assert!(matches(&["*.story.luau"], story));
        assert!(matches(&["**/*.story.luau"], story));
        assert!(!matches(&["src/*.story.luau"], story));
        assert!(matches(&["*.story.luau"], "DevPackages/Jest.lua"));

        for pattern in ["src/dev", "src/dev/", "src/dev/**", "./src/dev", "/src/dev"] {
            assert!(matches(&[pattern], "src/dev"), "{pattern}");
            assert!(matches(&[pattern], "src/dev/a/b.luau"), "{pattern}");
            assert!(!matches(&[pattern], "src/devices.luau"), "{pattern}");
            assert!(!matches(&[pattern], "other/src/dev"), "{pattern}");
        }
        assert!(matches(&["dev/"], "src/shared/dev/a.luau"));
        assert!(matches(&["/dev"], "dev/a.luau"));
        assert!(!matches(&["/dev"], "src/dev/a.luau"));
    }

    #[test]
    fn the_last_pattern_that_matches_counts() {
        let patterns = ["src/dev", "!src/dev/keep", "*.story.luau"];
        assert!(matches(&patterns, "src/dev/a.luau"));
        assert!(!matches(&patterns, "src/dev/keep/a.luau"));
        assert!(matches(&patterns, "src/dev/keep/a.story.luau"));
        assert!(matches(&["!src/dev/keep", "src/dev"], "src/dev/keep"));
        assert!(!matches(&["!DevPackages"], "DevPackages/Jest.lua"));
        assert!(matches(&["\\!dev"], "src/!dev/a.luau"));
    }

    #[test]
    fn a_long_list_is_cut_short() {
        let files = |count: u8| (0..count).map(|n| n.to_string()).collect();
        assert_eq!(summary(&files(3)), "0, 1, 2");
        assert_eq!(summary(&files(5)), "0, 1, 2 and 2 more");
    }
}
