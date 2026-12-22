//! Copies assets into the folder that Studio and Rustudio load `rbxasset://`
//! paths from, so that they work before they are on Roblox.
//!
//! Copies are named after the contents of the file. Projects can share them,
//! and everyone who has the same file has it under the same path.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use asphalt::asset::Asset;
use resvg::usvg::fontdb;

use super::in_parallel;
use super::scan::AssetFile;

/// Folder inside the content folder that belongs to evi.
const FOLDER: &str = "evi";
/// Copies that no project has used for this long are removed.
const MAX_AGE: Duration = Duration::from_secs(60 * 60 * 24 * 30);
/// How often a copy that is in use is marked as such.
const TOUCH_AFTER: Duration = Duration::from_secs(60 * 60 * 24);

/// An asset to have a local copy of.
pub struct LocalCopy<'a> {
    pub file: &'a AssetFile,
    pub bleed: bool,
}

impl LocalCopy<'_> {
    pub fn uri(&self) -> String {
        format!("rbxasset://{FOLDER}/{}", self.file_name())
    }

    fn file_name(&self) -> String {
        let hash = &self.file.hash[..32];
        match self.file.extension.as_str() {
            _ if self.file.is_image() && self.bleed => format!("{hash}.png"),
            "svg" => format!("{hash}-raw.png"),
            extension => format!("{hash}-raw.{extension}"),
        }
    }
}

/// Get a file ready for Roblox: SVGs are drawn and transparent edges filled.
pub fn prepare(file: &AssetFile, bleed: bool, fonts: &Arc<fontdb::Database>) -> Result<Asset> {
    let data = fs::read(&file.path)?;
    let name = format!("asset.{}", file.extension);
    let mut asset = Asset::new(name.into(), data.into())?;
    if file.is_image() {
        asset.process(fonts.clone(), bleed)?;
    }
    Ok(asset)
}

/// Make sure that every content folder has all copies. Returns how many files
/// had to be written.
pub fn install(copies: &[LocalCopy], content_dirs: &[PathBuf]) -> usize {
    let folders: Vec<PathBuf> = content_dirs
        .iter()
        .map(|dir| dir.join(FOLDER))
        .filter(|folder| match fs::create_dir_all(folder) {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(
                    "can't make local assets available in {}: {err}",
                    folder.display()
                );
                false
            }
        })
        .collect();
    let missing: Vec<(&LocalCopy, Vec<PathBuf>)> = copies
        .iter()
        .filter_map(|copy| {
            let targets: Vec<PathBuf> = folders
                .iter()
                .map(|folder| folder.join(copy.file_name()))
                .filter(|target| !is_installed(target))
                .collect();
            (!targets.is_empty()).then_some((copy, targets))
        })
        .collect();
    if missing.is_empty() {
        return 0;
    }

    let fonts = fonts_for(missing.iter().map(|(copy, _)| copy.file));
    in_parallel(&missing, |(copy, targets)| {
        match write_copy(copy, targets, &fonts) {
            Ok(()) => 1,
            Err(err) => {
                tracing::warn!("can't use {}: {err:#}", copy.file.path.display());
                0
            }
        }
    })
    .into_iter()
    .sum()
}

fn write_copy(copy: &LocalCopy, targets: &[PathBuf], fonts: &Arc<fontdb::Database>) -> Result<()> {
    let data = prepare(copy.file, copy.bleed, fonts)?.data;
    for target in targets {
        // Studio must never load half a file.
        let partial = target.with_extension(format!("{}.part", std::process::id()));
        fs::write(&partial, &data)
            .and_then(|()| fs::rename(&partial, target))
            .with_context(|| format!("failed to write {}", target.display()))?;
    }
    Ok(())
}

/// Whether the copy exists, marking it as still in use.
fn is_installed(target: &Path) -> bool {
    let Ok(meta) = fs::metadata(target) else {
        return false;
    };
    if age(&meta).is_some_and(|age| age > TOUCH_AFTER) {
        let _ = fs::File::options()
            .append(true)
            .open(target)
            .and_then(|file| file.set_modified(SystemTime::now()));
    }
    true
}

/// Whether the content folders still have what evi put there. A Studio update
/// starts with an empty folder.
pub fn is_ready(content_dirs: &[PathBuf]) -> bool {
    content_dirs.iter().all(|dir| dir.join(FOLDER).is_dir())
}

/// Remove copies that nothing has used in a while. Call this after `install`,
/// which marks the ones in use.
pub fn remove_old(content_dirs: &[PathBuf]) {
    for dir in content_dirs {
        let Ok(entries) = fs::read_dir(dir.join(FOLDER)) else {
            continue;
        };
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .is_ok_and(|meta| meta.is_file() && age(&meta).is_some_and(|age| age > MAX_AGE));
            if old {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

fn age(meta: &fs::Metadata) -> Option<Duration> {
    SystemTime::now().duration_since(meta.modified().ok()?).ok()
}

/// Loading the system's fonts takes a while, so only do it for drawings that
/// have text in them.
pub fn fonts_for<'a>(files: impl IntoIterator<Item = &'a AssetFile>) -> Arc<fontdb::Database> {
    let mut fonts = fontdb::Database::new();
    let has_text = files.into_iter().any(|file| {
        file.extension == "svg"
            && fs::read(&file.path).is_ok_and(|data| data.windows(5).any(|bytes| bytes == b"<text"))
    });
    if has_text {
        fonts.load_system_fonts();
    }
    Arc::new(fonts)
}
