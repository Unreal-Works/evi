//! Files in which evi remembers things about a project. They are outside the
//! project, and evi can do without them.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::launch;

/// Where the `kind` of thing is kept for the project in the current directory.
pub fn project_file(kind: &str) -> PathBuf {
    let project = env::current_dir().unwrap_or_default();
    let name = blake3_legacy::hash(project.to_string_lossy().as_bytes()).to_hex();
    launch::cache_dir()
        .join(kind)
        .join(format!("{}.json", &name[..32]))
}

/// A file that is missing or broken is like an empty one.
pub fn read<T: DeserializeOwned + Default>(path: &Path) -> T {
    fs::read(path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

pub fn write(path: &Path, value: &impl Serialize) -> Result<()> {
    let dir = path.parent().context("the cache has no folder")?;
    fs::create_dir_all(dir)?;
    // Another evi could be reading it.
    let partial = path.with_extension(format!("{}.partial", std::process::id()));
    fs::write(&partial, serde_json::to_vec(value)?)
        .and_then(|()| fs::rename(&partial, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&partial);
        })
        .with_context(|| format!("failed to write {}", path.display()))
}
