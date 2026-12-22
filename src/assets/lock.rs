//! `evi.lock`, the committed record of what is already on Roblox.
//!
//! Asset IDs are kept by the hash of the file they were made from, so renaming
//! a file never uploads it again, and by owner, so moving a game to a group
//! can't quietly keep using the old owner's assets.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::Creator;

pub const LOCK_FILE: &str = "evi.lock";

const VERSION: u32 = 1;
const HEADER: &str = "# Written by evi. Commit this file, and leave the editing to evi.\n";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lock {
    version: u32,
    /// Asset IDs by owner, such as `group:1234`, then by file hash.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    assets: BTreeMap<String, BTreeMap<String, u64>>,
}

impl Default for Lock {
    fn default() -> Self {
        Self {
            version: VERSION,
            assets: BTreeMap::new(),
        }
    }
}

impl Lock {
    /// Read the lock file, or start an empty one when there is none.
    ///
    /// A lock with leftovers of a Git merge is put back together, because every
    /// line in it stands on its own and both sides are always wanted.
    pub fn load(path: &Path) -> Result<Self> {
        let raw = match fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(err) => {
                return Err(err).with_context(|| format!("failed to read {}", path.display()));
            }
        };
        let lock = match toml::from_str::<Self>(&raw) {
            Ok(lock) => lock,
            Err(err) => {
                let lock = toml::from_str::<Self>(&merge_both_sides(&raw))
                    .map_err(|_| err)
                    .with_context(|| format!("failed to parse {}", path.display()))?;
                lock.save(path)?;
                tracing::info!(
                    "{} had both sides of a merge in it, evi kept both",
                    path.display()
                );
                lock
            }
        };
        if lock.version > VERSION {
            bail!(
                "{} was written by a newer evi, update evi to use it",
                path.display()
            );
        }
        Ok(lock)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let body = toml::to_string(self).context("failed to write the lock file")?;
        fs::write(path, format!("{HEADER}{body}"))
            .with_context(|| format!("failed to write {}", path.display()))
    }

    /// The ID a file already has on Roblox. Without a configured owner, any
    /// owner's ID will do.
    pub fn asset(&self, owner: Option<Creator>, hash: &str) -> Option<u64> {
        match owner {
            Some(owner) => self.assets.get(&owner.to_string())?.get(hash).copied(),
            None => self.assets.values().find_map(|ids| ids.get(hash).copied()),
        }
    }

    pub fn insert_asset(&mut self, owner: Creator, hash: String, id: u64) {
        self.assets
            .entry(owner.to_string())
            .or_default()
            .insert(hash, id);
    }
}

/// Undo a merge conflict by keeping the lines of both sides. When both sides
/// set the same key, the first one wins.
fn merge_both_sides(raw: &str) -> String {
    let mut sections: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    let mut section = String::new();
    let mut before_conflict = String::new();
    let mut in_base = false;

    for line in raw.lines().map(str::trim) {
        if line.starts_with("<<<<<<<") {
            before_conflict.clone_from(&section);
        } else if line.starts_with("|||||||") {
            // The common ancestor, which `merge.conflictStyle = diff3` shows.
            in_base = true;
        } else if line.starts_with("=======") {
            in_base = false;
            section.clone_from(&before_conflict);
        } else if in_base || line.starts_with(">>>>>>>") || line.starts_with('#') {
            continue;
        } else if line.starts_with('[') {
            section = line.to_string();
            sections.entry(section.clone()).or_default();
        } else if let Some((key, value)) = line.split_once('=') {
            sections
                .entry(section.clone())
                .or_default()
                .entry(key.trim().to_string())
                .or_insert_with(|| value.trim().to_string());
        }
    }

    let mut merged = String::new();
    for (header, entries) in sections {
        merged.push_str(&header);
        merged.push('\n');
        for (key, value) in entries {
            merged.push_str(&format!("{key} = {value}\n"));
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::CreatorType;

    const GROUP: Creator = Creator {
        kind: CreatorType::Group,
        id: 7,
    };
    const USER: Creator = Creator {
        kind: CreatorType::User,
        id: 1,
    };

    #[test]
    fn keeps_one_line_per_asset() {
        let mut lock = Lock::default();
        lock.insert_asset(GROUP, "bb".into(), 2);
        lock.insert_asset(GROUP, "aa".into(), 1);
        assert_eq!(
            toml::to_string(&lock).expect("serialize"),
            "version = 1\n\n[assets.\"group:7\"]\naa = 1\nbb = 2\n"
        );
    }

    #[test]
    fn ids_belong_to_an_owner() {
        let mut lock = Lock::default();
        lock.insert_asset(USER, "aa".into(), 1);
        assert_eq!(lock.asset(Some(USER), "aa"), Some(1));
        assert_eq!(lock.asset(Some(GROUP), "aa"), None);
        assert_eq!(lock.asset(None, "aa"), Some(1));
    }

    #[test]
    fn keeps_both_sides_of_a_conflict() {
        let raw = "version = 1\n\n[assets.\"group:7\"]\naa = 1\n<<<<<<< HEAD\nbb = 2\ndd = 4\n\
                   ||||||| base\nzz = 26\n=======\nbb = 9\ncc = 3\n>>>>>>> theirs\nee = 5\n";
        let lock: Lock = toml::from_str(&merge_both_sides(raw)).expect("parse");
        let ids: Vec<_> = ["aa", "bb", "cc", "dd", "ee", "zz"]
            .iter()
            .map(|hash| lock.asset(Some(GROUP), hash))
            .collect();
        assert_eq!(ids, [Some(1), Some(2), Some(3), Some(4), Some(5), None]);
    }

    #[test]
    fn a_conflict_can_span_owners() {
        let raw = "version = 1\n<<<<<<< HEAD\n[assets.\"group:7\"]\naa = 1\n=======\n\
                   [assets.\"user:1\"]\nbb = 2\n>>>>>>> theirs\n";
        let lock: Lock = toml::from_str(&merge_both_sides(raw)).expect("parse");
        assert_eq!(lock.asset(Some(GROUP), "aa"), Some(1));
        assert_eq!(lock.asset(Some(USER), "bb"), Some(2));
    }

    #[test]
    fn keeps_the_first_of_two_ids_for_one_file() {
        let raw = "version = 1\n[assets.\"group:7\"]\naa = 1\naa = 2\n";
        assert!(toml::from_str::<Lock>(raw).is_err());
        let lock: Lock = toml::from_str(&merge_both_sides(raw)).expect("parse");
        assert_eq!(lock.asset(Some(GROUP), "aa"), Some(1));
    }
}
