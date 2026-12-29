//! Remembers which files are formatted, so that only the ones that changed go
//! through StyLua again.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::cache;
use crate::tools::stylua::Style;

/// The formatted files of one project.
///
/// Entries are hashes of everything that the result depends on: the contents,
/// the settings and the evi that formatted them. An outdated entry is just one
/// that doesn't match.
pub struct Formatted {
    path: PathBuf,
    /// What the hashes start with.
    base: blake3_legacy::Hasher,
    entries: BTreeMap<String, String>,
    changed: bool,
}

impl Formatted {
    /// What is known about the project in the current directory. Without a
    /// readable cache, that is nothing.
    pub fn load(style: &Style) -> Self {
        Self::at(
            cache::project_file("fmt"),
            &format!("{} {style:?}", this_evi()),
        )
    }

    fn at(path: PathBuf, fingerprint: &str) -> Self {
        let mut base = blake3_legacy::Hasher::new();
        base.update(fingerprint.as_bytes());
        // Can't be in the fingerprint, so it can't run into the contents.
        base.update(&[0]);
        let entries = cache::read(&path);
        Self {
            path,
            base,
            entries,
            changed: false,
        }
    }

    pub fn hash(&self, source: &str) -> String {
        let mut hasher = self.base.clone();
        hasher.update(source.as_bytes());
        hasher.finalize().to_hex().to_string()
    }

    pub fn contains(&self, file: &Path, hash: &str) -> bool {
        self.entries
            .get(file.to_string_lossy().as_ref())
            .is_some_and(|known| known == hash)
    }

    /// Only for contents that StyLua left as they were. What it has just
    /// rewritten can still change when it's formatted again, and then
    /// `evi fmt --check` would pass here but fail on another machine.
    pub fn insert(&mut self, file: &Path, hash: String) {
        self.entries
            .insert(file.to_string_lossy().into_owned(), hash);
        self.changed = true;
    }

    /// Formatting works without the cache, so failing to write it isn't an error.
    pub fn save(mut self) {
        if !self.changed {
            return;
        }
        self.entries.retain(|file, _| Path::new(file).exists());
        if let Err(err) = cache::write(&self.path, &self.entries) {
            tracing::debug!("couldn't remember the formatted files: {err:#}");
        }
    }
}

/// Tells builds of evi apart, because each can come with another StyLua. The
/// version alone doesn't, since it's a placeholder outside of releases.
fn this_evi() -> String {
    let built = env::current_exe()
        .and_then(fs::metadata)
        .ok()
        .map(|exe| {
            let modified = exe
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .unwrap_or_default();
            (exe.len(), modified.as_nanos())
        })
        .unwrap_or_default();
    format!("{} {built:?}", env!("CARGO_PKG_VERSION"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remembers_until_something_changes() {
        let dir = env::temp_dir().join(format!("evi-formatted-{}", std::process::id()));
        let file = dir.join("a.luau");
        let gone = dir.join("gone.luau");
        let cache = dir.join("cache/project.json");
        fs::create_dir_all(&dir).unwrap();
        fs::write(&file, "").unwrap();

        let mut formatted = Formatted::at(cache.clone(), "one");
        let hash = formatted.hash("local a = 1\n");
        assert!(!formatted.contains(&file, &hash));
        formatted.insert(&file, hash.clone());
        formatted.insert(&gone, hash.clone());
        formatted.save();

        let formatted = Formatted::at(cache.clone(), "one");
        assert!(formatted.contains(&file, &hash));
        assert!(!formatted.contains(&file, &formatted.hash("local a = 2\n")));
        assert!(
            !formatted.contains(&gone, &hash),
            "removed files are dropped"
        );

        let other = Formatted::at(cache.clone(), "two");
        assert!(!other.contains(&file, &other.hash("local a = 1\n")));

        fs::write(&cache, "{ broken").unwrap();
        assert!(!Formatted::at(cache, "one").contains(&file, &hash));

        let _ = fs::remove_dir_all(&dir);
    }
}
