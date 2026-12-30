//! The plugins that Roblox Studio has on this computer. evi only ever reads them.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use walkdir::WalkDir;

/// The one that `evi plugin install` writes. Rustudio web gets evi's plugin in another
/// way.
const EVI_PLUGIN: &str = "RojoManagedPlugin.rbxm";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StudioPlugin {
    pub file: PathBuf,
    pub source: Source,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// In the Plugins folder, with its path in there.
    Local(String),
    /// From the Creator Store.
    Store { asset: u64, version: u64 },
}

/// The plugins that Studio would load from its folder, which is `Roblox` in
/// `%LOCALAPPDATA%` or, on macOS, in Documents.
pub fn find(roblox: &Path) -> Vec<StudioPlugin> {
    let mut plugins = local(&roblox.join("Plugins"));
    plugins.extend(from_store(roblox));
    plugins
}

/// Like Studio, scripts from every folder, but models only from the top one.
fn local(folder: &Path) -> Vec<StudioPlugin> {
    let files = WalkDir::new(folder)
        .follow_links(true)
        .sort_by_file_name()
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file());
    files
        .filter_map(|entry| {
            let extension = entry.path().extension()?.to_str()?.to_ascii_lowercase();
            let is_plugin = match extension.as_str() {
                "lua" => true,
                "rbxm" | "rbxmx" => entry.depth() == 1 && entry.file_name() != EVI_PLUGIN,
                _ => false,
            };
            let path = entry.path().strip_prefix(folder).ok()?;
            let parts: Option<Vec<_>> = path.iter().map(|part| part.to_str()).collect();
            is_plugin.then_some(StudioPlugin {
                source: Source::Local(parts?.join("/")),
                file: entry.path().to_path_buf(),
            })
        })
        .collect()
}

/// `<user>/InstalledPlugins/<asset>/<version>/Plugin.rbxm`, where older versions can
/// still be around. Of several accounts, this takes the one that got a plugin last.
fn from_store(roblox: &Path) -> Vec<StudioPlugin> {
    let accounts = numbered(roblox).filter_map(|(_, account)| {
        let mut newest = BTreeMap::new();
        for (asset, folder) in numbered(&account.join("InstalledPlugins")) {
            let versions = numbered(&folder).filter_map(|(version, folder)| {
                let file = folder.join("Plugin.rbxm");
                let modified = fs::metadata(&file).ok()?.modified().ok()?;
                Some((modified, version, file))
            });
            if let Some(version) = versions.max() {
                newest.insert(asset, version);
            }
        }
        let last = newest.values().map(|(modified, ..)| *modified).max()?;
        Some((last, newest))
    });
    let newest = accounts.max_by_key(|(last, _): &(SystemTime, _)| *last);
    let plugins = newest.map(|(_, plugins)| plugins).unwrap_or_default();
    plugins
        .into_iter()
        .map(|(asset, (_, version, file))| StudioPlugin {
            file,
            source: Source::Store { asset, version },
        })
        .collect()
}

/// The folders in a folder that have an ID as their name.
fn numbered(folder: &Path) -> impl Iterator<Item = (u64, PathBuf)> + use<> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| Some((entry.file_name().to_str()?.parse().ok()?, entry.path())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn finds_what_studio_loads() {
        let root = tempfile::tempdir().expect("temp dir");
        let write = |path: &str, age: u64| {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().expect("parent")).expect("folder");
            fs::write(&path, "x").expect("write");
            let file = fs::File::options().write(true).open(&path).expect("open");
            file.set_modified(SystemTime::now() - Duration::from_secs(age))
                .expect("set time");
        };
        assert_eq!(find(root.path()), []);

        for file in ["B.rbxm", "a.rbxmx", EVI_PLUGIN, "Tools/deep.lua"] {
            write(&format!("Plugins/{file}"), 0);
        }
        for file in ["Tools/deep.rbxm", "new.luau", "notes.txt"] {
            write(&format!("Plugins/{file}"), 0);
        }
        // Versions don't have to go up.
        write("9/InstalledPlugins/55/200/Plugin.rbxm", 50);
        write("9/InstalledPlugins/55/100/Plugin.rbxm", 10);
        write("9/InstalledPlugins/55/settings.json", 0);
        write("9/InstalledPlugins/0/settings.json", 0);
        write("8/InstalledPlugins/77/1/Plugin.rbxm", 20);
        write("logs/InstalledPlugins/66/1/Plugin.rbxm", 0);

        let sources: Vec<_> = find(root.path())
            .into_iter()
            .map(|plugin| plugin.source)
            .collect();
        let local = |path: &str| Source::Local(path.to_string());
        assert_eq!(
            sources,
            [
                local("B.rbxm"),
                local("Tools/deep.lua"),
                local("a.rbxmx"),
                Source::Store {
                    asset: 55,
                    version: 100
                },
            ]
        );
    }
}
