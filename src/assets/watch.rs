//! Keeps assets and the module up to date while `evi dev` or the language server
//! runs.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use super::content;
use super::scan::Source;
use super::{Assets, working_values};
use crate::config::EviConfig;
use crate::lock::LOCK_FILE;
use crate::rbx::module;
use crate::studio;

/// Looking at the files is cheap, and unlike file events it also works for a
/// Windows folder seen from WSL.
const INTERVAL: Duration = Duration::from_millis(400);
/// Studio updates into a new folder, and Rustudio downloads its content on its
/// first start. Look for those less often, since it can mean asking Windows.
const CONTENT_DIRS_EVERY: u32 = 25;

/// Follow changes to the assets, evi.toml and evi.lock on a thread of its own.
///
/// With `install`, local files are also copied to Studio's content folder.
pub fn watch(config: &EviConfig, path: Option<&Path>, install: bool) {
    let path = path.map(Path::to_path_buf);
    if path.is_none() && config.rbx.module().is_none() {
        return;
    }
    let config = config.clone();
    thread::spawn(move || run(config, path.as_deref(), install));
}

fn sources(config: &EviConfig) -> Vec<Source> {
    let settings = config.rbx.assets.iter();
    settings
        .flat_map(|settings| settings.inputs())
        .filter_map(|(_, input)| Source::parse(&input.path).ok())
        .collect()
}

fn run(mut config: EviConfig, path: Option<&Path>, install: bool) {
    let mut folders = sources(&config);
    let read_settings = || path.and_then(|path| fs::read(path).ok());
    let snapshot = |folders: &[Source]| {
        let files: Vec<_> = folders.iter().map(Source::fingerprint).collect();
        (files, fs::read(LOCK_FILE).ok(), read_settings())
    };
    let mut settings = read_settings();

    let find_content_dirs = |config: &EviConfig| match install && config.rbx.assets.is_some() {
        true => studio::content_dirs(&config.studio),
        false => Vec::new(),
    };
    let mut content_dirs = find_content_dirs(&config);
    let mut was_ready = content::is_ready(&content_dirs);
    let mut known = pending(&config);
    if install {
        announce(&known, &BTreeSet::new());
    }
    // Files may have changed since the module was written: finding the content
    // folders takes a moment, above all in WSL. So always update once.
    let mut applied = None;
    let mut seen = snapshot(&folders);
    for tick in 1u32.. {
        thread::sleep(INTERVAL);
        let mut moved = false;
        if install && tick.is_multiple_of(CONTENT_DIRS_EVERY) {
            let dirs = find_content_dirs(&config);
            let is_ready = content::is_ready(&dirs);
            moved = dirs != content_dirs || (was_ready && !is_ready);
            was_ready = is_ready;
            content_dirs = dirs;
        }
        let now = snapshot(&folders);
        // Wait until a file that is still being saved stays the same.
        let settled = now == seen;
        seen = now;
        if !settled || (applied.as_ref() == Some(&seen) && !moved) {
            continue;
        }

        if seen.2 != settings {
            settings.clone_from(&seen.2);
            // Someone may be in the middle of changing it.
            match EviConfig::load(path) {
                Ok((changed, _)) => {
                    config = changed;
                    content_dirs = find_content_dirs(&config);
                }
                Err(err) => tracing::warn!("keeping the last settings: {err:#}"),
            }
            folders = sources(&config);
            seen = snapshot(&folders);
        }
        match update(&config, &content_dirs) {
            Ok(()) => {
                let current = pending(&config);
                if install {
                    announce(&current, &known);
                }
                known = current;
            }
            Err(err) => tracing::error!("[rbx]: {err:#}"),
        }
        applied = Some(seen.clone());
    }
}

fn update(config: &EviConfig, content_dirs: &[PathBuf]) -> anyhow::Result<()> {
    let assets = Assets::load(config)?;
    let values = working_values(config);
    if let Some(assets) = &assets {
        // The copy has to be there before the game asks for it.
        assets.install(values, content_dirs);
    }
    module::write(config, assets.as_ref(), values)
}

/// Files that aren't on Roblox: whether Studio can load them, name, contents.
type Pending = BTreeSet<(bool, PathBuf, String)>;

fn pending(config: &EviConfig) -> Pending {
    let Ok(Some(assets)) = Assets::load(config) else {
        return BTreeSet::new();
    };
    let (local, unusable) = assets.not_uploaded();
    let entry = |usable: bool| {
        move |file: &super::AssetFile| (usable, file.path.clone(), file.hash.clone())
    };
    local
        .into_iter()
        .map(entry(true))
        .chain(unusable.into_iter().map(entry(false)))
        .collect()
}

fn announce(current: &Pending, known: &Pending) {
    let names = |usable: bool| -> Vec<&Path> {
        current
            .difference(known)
            .filter(|(can_load, _, _)| *can_load == usable)
            .map(|(_, path, _)| path.as_path())
            .collect()
    };
    match names(true).as_slice() {
        [] => {}
        [path] => tracing::info!("{} is ready to use on this computer", path.display()),
        paths => tracing::info!("{} assets are ready to use on this computer", paths.len()),
    }
    for path in names(false) {
        tracing::warn!(
            "{} has to be on Roblox before Studio can load it, its value is empty until then",
            path.display()
        );
    }
}
