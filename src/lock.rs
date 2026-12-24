//! `evi.lock`, the committed record of what is already on Roblox, and of the commits
//! that packages from Git are at.
//!
//! Everything is on a line of its own, so that Git can merge most changes.
//!
//! Asset IDs are kept by the hash of the file they were made from, so renaming
//! a file never uploads it again, and by owner, so moving a game to a group
//! can't quietly keep using the old owner's assets.

use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::config::Creator;

pub const LOCK_FILE: &str = "evi.lock";

const VERSION: u32 = 1;
const HEADER: &str = "# Written by evi. Commit this file, and leave the editing to evi.\n";

/// Commits by the URL of a repository, then by the tag or branch they were found at.
pub type GitCommits = BTreeMap<String, BTreeMap<String, String>>;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Lock {
    version: u32,
    /// Asset IDs by owner, such as `group:1234`, then by file hash.
    #[serde(default)]
    assets: BTreeMap<String, BTreeMap<String, u64>>,
    /// Uploads that Roblox was still working on when evi last heard of them,
    /// like `assets`. Asking for them again finds the ID without uploading the
    /// file a second time.
    #[serde(default)]
    uploading: BTreeMap<String, BTreeMap<String, String>>,
    /// What is for sale and to earn, by universe, kind, and key in evi.toml.
    #[serde(default)]
    rbx: BTreeMap<String, BTreeMap<String, BTreeMap<String, Synced>>>,
    /// Images of the game's own page, by universe, what they are for, and hash.
    /// Roblox gives them another ID in each of these.
    #[serde(default)]
    images: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    /// What the packages from Git are installed from.
    #[serde(default)]
    pub git: GitCommits,
}

/// Something of the game that is on Roblox, as evi last left it there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct Synced {
    pub id: u64,
    #[serde(flatten)]
    pub fields: Fields,
}

/// Settings by name. Only the ones that evi.toml has.
pub type Fields = BTreeMap<String, Field>;

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum Field {
    Bool(bool),
    Number(u64),
    Text(String),
}

impl Field {
    /// Whether Roblox would show the same. It trims text.
    pub fn same_as(&self, other: &Field) -> bool {
        match (self, other) {
            (Field::Text(a), Field::Text(b)) => {
                let plain = |text: &str| text.replace("\r\n", "\n").trim().to_string();
                plain(a) == plain(b)
            }
            _ => self == other,
        }
    }
}

/// As in TOML, on one line.
impl fmt::Display for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Field::Bool(value) => write!(f, "{value}"),
            Field::Number(value) => write!(f, "{value}"),
            Field::Text(value) => f.write_str(&quote(value)),
        }
    }
}

impl From<&str> for Field {
    fn from(value: &str) -> Self {
        Field::Text(value.to_string())
    }
}

impl From<u64> for Field {
    fn from(value: u64) -> Self {
        Field::Number(value)
    }
}

impl From<bool> for Field {
    fn from(value: bool) -> Self {
        Field::Bool(value)
    }
}

impl Default for Lock {
    fn default() -> Self {
        Self {
            version: VERSION,
            assets: BTreeMap::new(),
            uploading: BTreeMap::new(),
            rbx: BTreeMap::new(),
            images: BTreeMap::new(),
            git: BTreeMap::new(),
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
        // Being stopped halfway must not cost the IDs that are already in it.
        let partial = path.with_extension("lock.part");
        fs::write(&partial, self.to_toml())
            .and_then(|()| fs::rename(&partial, path))
            .with_context(|| format!("failed to write {}", path.display()))
    }

    fn to_toml(&self) -> String {
        let mut toml = format!("{HEADER}version = {}\n", self.version);
        let mut section = |path: &[&str], lines: Vec<(&String, String)>| {
            if lines.is_empty() {
                return;
            }
            let path: Vec<String> = path.iter().map(|part| key(part)).collect();
            let _ = writeln!(toml, "\n[{}]", path.join("."));
            for (name, value) in lines {
                let _ = writeln!(toml, "{} = {value}", key(name));
            }
        };
        for (owner, ids) in &self.assets {
            let lines = ids.iter().map(|(hash, id)| (hash, id.to_string()));
            section(&["assets", owner], lines.collect());
        }
        for (owner, operations) in &self.uploading {
            let lines = operations.iter().map(|(hash, name)| (hash, quote(name)));
            section(&["uploading", owner], lines.collect());
        }
        for (universe, kinds) in &self.rbx {
            for (kind, items) in kinds {
                let lines = items.iter().map(|(name, item)| {
                    let mut line = format!("{{ id = {}", item.id);
                    for (field, value) in &item.fields {
                        let _ = write!(line, ", {} = {value}", key(field));
                    }
                    (name, line + " }")
                });
                section(&["rbx", universe, kind], lines.collect());
            }
        }
        for (universe, uses) in &self.images {
            for (usage, ids) in uses {
                let lines = ids.iter().map(|(hash, id)| (hash, quote(id)));
                section(&["images", universe, usage], lines.collect());
            }
        }
        for (url, revs) in &self.git {
            let lines = revs.iter().map(|(rev, commit)| (rev, quote(commit)));
            section(&["git", url], lines.collect());
        }
        toml
    }

    /// The uploaded images for one part of the game's page, by hash.
    pub fn images(&self, universe: u64, usage: &str) -> BTreeMap<String, String> {
        let uses = self.images.get(&universe.to_string());
        uses.and_then(|uses| uses.get(usage))
            .cloned()
            .unwrap_or_default()
    }

    pub fn insert_image(&mut self, universe: u64, usage: &str, hash: &str, id: String) {
        self.images
            .entry(universe.to_string())
            .or_default()
            .entry(usage.to_string())
            .or_default()
            .insert(hash.to_string(), id);
    }

    /// Everything of a kind that is on Roblox, by its key in evi.toml.
    pub fn items(&self, universe: u64, kind: &str) -> Option<&BTreeMap<String, Synced>> {
        self.rbx.get(&universe.to_string())?.get(kind)
    }

    pub fn insert_item(&mut self, universe: u64, kind: &str, name: &str, item: Synced) {
        let items = self
            .rbx
            .entry(universe.to_string())
            .or_default()
            .entry(kind.to_string())
            .or_default();
        // It may have had another key before.
        items.retain(|_, other| other.id != item.id);
        items.insert(name.to_string(), item);
    }

    /// The ID a file already has on Roblox. Without a configured owner, any
    /// owner's ID will do.
    pub fn asset(&self, owner: Option<Creator>, hash: &str) -> Option<u64> {
        match owner {
            Some(owner) => self.assets.get(&owner.to_string())?.get(hash).copied(),
            None => self.assets.values().find_map(|ids| ids.get(hash).copied()),
        }
    }

    /// Whose asset a file is when it isn't the configured owner's.
    pub fn other_owner(&self, owner: Option<Creator>, hash: &str) -> Option<String> {
        let owner = owner?.to_string();
        self.assets
            .iter()
            .find(|(other, ids)| **other != owner && ids.contains_key(hash))
            .map(|(other, _)| other.clone())
    }

    pub fn insert_asset(&mut self, owner: Creator, hash: String, id: u64) {
        let owner = owner.to_string();
        self.finish_upload(&owner, &hash);
        self.assets.entry(owner).or_default().insert(hash, id);
    }

    pub fn operation(&self, owner: Creator, hash: &str) -> Option<&str> {
        let operations = self.uploading.get(&owner.to_string())?;
        operations.get(hash).map(String::as_str)
    }

    /// Remember, or with `None` forget, the operation that makes an asset.
    pub fn set_operation(&mut self, owner: Creator, hash: &str, operation: Option<&str>) {
        let owner = owner.to_string();
        match operation {
            Some(operation) => {
                let operations = self.uploading.entry(owner).or_default();
                operations.insert(hash.to_string(), operation.to_string());
            }
            None => self.finish_upload(&owner, hash),
        }
    }

    fn finish_upload(&mut self, owner: &str, hash: &str) {
        if let Some(operations) = self.uploading.get_mut(owner) {
            operations.remove(hash);
            if operations.is_empty() {
                self.uploading.remove(owner);
            }
        }
    }
}

fn key(name: &str) -> String {
    let is_bare = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if !name.is_empty() && name.chars().all(is_bare) {
        name.to_string()
    } else {
        quote(name)
    }
}

/// A TOML string that never takes more than one line.
fn quote(text: &str) -> String {
    let mut quoted = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => quoted.push_str("\\\""),
            '\\' => quoted.push_str("\\\\"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(quoted, "\\u{:04X}", c as u32);
            }
            c => quoted.push(c),
        }
    }
    quoted + "\""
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
            lock.to_toml().strip_prefix(HEADER).expect("header"),
            "version = 1\n\n[assets.\"group:7\"]\naa = 1\nbb = 2\n"
        );
    }

    #[test]
    fn everything_survives_being_written() {
        let mut lock = Lock::default();
        lock.insert_asset(GROUP, "aa".into(), 1);
        lock.set_operation(USER, "bb", Some("operations/x-1"));
        let fields = Fields::from([
            ("description".into(), "a \"b\"\n\\ = \u{1}é".into()),
            ("price".into(), 49.into()),
            ("is_for_sale".into(), true.into()),
        ]);
        for name in ["shard_pouch", "shard pile"] {
            let id = name.len() as u64;
            let fields = fields.clone();
            lock.insert_item(5, "products", name, Synced { id, fields });
        }
        let revs = BTreeMap::from([("v1.0.0".to_string(), "abc".to_string())]);
        lock.git.insert("https://github.com/a/b".to_string(), revs);
        let toml = lock.to_toml();
        assert_eq!(
            toml::from_str::<Lock>(&toml).expect("parse"),
            lock,
            "{toml}"
        );
        // The same goes for a lock that had to be put back together.
        let repaired = merge_both_sides(&toml);
        assert_eq!(toml::from_str::<Lock>(&repaired).expect("parse"), lock);
        assert_eq!(toml.matches("shard").count(), 2, "{toml}");
    }

    #[test]
    fn an_item_with_a_new_key_leaves_the_old_one() {
        let mut lock = Lock::default();
        let item = Synced {
            id: 1,
            ..Synced::default()
        };
        lock.insert_item(5, "products", "old", item.clone());
        lock.insert_item(5, "products", "new", item);
        let names: Vec<_> = lock.items(5, "products").unwrap().keys().collect();
        assert_eq!(names, ["new"]);
        assert!(lock.items(6, "products").is_none());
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
