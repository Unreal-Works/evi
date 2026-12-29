//! Plugins: what a project adds to `evi dev`, on both ends of the connection.
//!
//! A plugin is a folder. `server.luau` runs in evi and can answer requests of the
//! game, `studio.luau` runs in evi's Studio plugin. Either one is optional.

mod game;
mod routes;
mod server;
mod studio;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use librojo::{EviRequest, EviResponse, EviRouter, TreeHook};
use lune_std::LuneStandardLibrary;
use walkdir::WalkDir;

use crate::aliases;
use crate::config::{EviConfig, PluginConfig};
use server::{Answer, Server, Settings};
use studio::StudioPlugin;

/// Types that need no require, next to Roblox's own.
pub const TYPES: &str = include_str!("types.d.luau");

/// How often to look at the plugins' files, as for assets.
const INTERVAL: Duration = Duration::from_millis(400);
const GAME_ALIAS: &str = "evi";
const LUNE_ALIAS: &str = "lune";

/// The plugins of a running `evi dev`.
pub struct Plugins {
    url: String,
    all: Vec<Plugin>,
    state: Mutex<State>,
}

struct Plugin {
    name: String,
    folder: PathBuf,
    options: toml::Table,
}

/// Path, size and when it changed.
type CodeFile = (PathBuf, u64, Option<SystemTime>);

#[derive(Default)]
struct State {
    servers: BTreeMap<String, Server>,
    studio: Vec<StudioPlugin>,
    /// Changes whenever `studio` does, also when evi starts again.
    version: String,
}

impl Plugins {
    /// Start the plugins in evi.toml and follow their files, if there are any.
    pub fn start(config: &EviConfig, url: String) -> Result<Option<Arc<Self>>> {
        if config.plugins.is_empty() {
            return Ok(None);
        }
        let mut all = Vec::new();
        for (name, plugin) in &config.plugins {
            let (folder, options) = match plugin {
                PluginConfig::Folder(folder) => (folder, toml::Table::new()),
                PluginConfig::WithOptions { path, options } => (path, options.clone()),
            };
            let plugin = Plugin {
                name: name.clone(),
                folder: folder.clone(),
                options,
            };
            if plugin.side("server").is_none() && plugin.side("studio").is_none() {
                bail!(
                    "plugin {name} needs a server.luau or a studio.luau in {}",
                    folder.display()
                );
            }
            all.push(plugin);
        }

        let plugins = Arc::new(Self {
            url,
            all,
            state: Mutex::default(),
        });
        let mut seen: Vec<_> = plugins.all.iter().map(Plugin::fingerprint).collect();
        for plugin in &plugins.all {
            plugins.start_server(plugin);
        }
        plugins.pack();

        let watched = Arc::clone(&plugins);
        thread::spawn(move || {
            let mut applied = seen.clone();
            loop {
                thread::sleep(INTERVAL);
                let now: Vec<_> = watched.all.iter().map(Plugin::fingerprint).collect();
                // Wait until files that are still being saved stay the same.
                let settled = now == seen;
                seen = now;
                if !settled || seen == applied {
                    continue;
                }
                for (index, plugin) in watched.all.iter().enumerate() {
                    if seen[index] == applied[index] {
                        continue;
                    }
                    tracing::info!("plugin {} changed, starting it again", plugin.name);
                    // The server can keep what it has in memory if this isn't about it.
                    if plugin.for_server(&seen[index]) != plugin.for_server(&applied[index]) {
                        watched.start_server(plugin);
                    }
                }
                watched.pack();
                applied.clone_from(&seen);
            }
        });
        Ok(Some(plugins))
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    fn start_server(&self, plugin: &Plugin) {
        // The old one first, since both may want the same files or ports.
        self.state().servers.remove(&plugin.name);
        let Some(file) = plugin.side("server") else {
            return;
        };
        let server = Server::start(Settings {
            name: plugin.name.clone(),
            file,
            options: plugin.options.clone(),
            url: self.url.clone(),
        });
        self.state().servers.insert(plugin.name.clone(), server);
    }

    /// Get the Studio side ready for the next time that Studio asks.
    fn pack(&self) {
        let mut packed = Vec::new();
        for plugin in &self.all {
            if plugin.side("studio").is_none() {
                continue;
            }
            match studio::pack(&plugin.name, &plugin.folder) {
                Ok(model) => packed.push(StudioPlugin {
                    name: plugin.name.clone(),
                    options: plugin.options.clone(),
                    model,
                }),
                Err(err) => tracing::error!("plugin {}: {err:#}", plugin.name),
            }
        }
        let mut state = self.state();
        if state.version.is_empty() || state.studio != packed {
            let now = SystemTime::now().duration_since(UNIX_EPOCH);
            state.version = now.unwrap_or_default().as_nanos().to_string();
            state.studio = packed;
        }
    }

    /// What Studio gets when it asks for its side of the plugins.
    pub fn for_studio(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: studio::Request =
            rmp_serde::from_slice(body).context("invalid request for plugins")?;
        let state = self.state();
        let is_new = request.version != state.version;
        let response = studio::Response {
            version: &state.version,
            plugins: if is_new { &state.studio } else { &[] },
        };
        Ok(rmp_serde::to_vec_named(&response)?)
    }

    /// Lets the plugins answer what Rojo doesn't.
    pub fn router(self: &Arc<Self>) -> EviRouter {
        let plugins = Arc::clone(self);
        Arc::new(move |request| plugins.answer(&request))
    }

    fn answer(
        &self,
        request: &EviRequest,
    ) -> Option<Pin<Box<dyn Future<Output = EviResponse> + Send>>> {
        let state = self.state();
        let mut wrong_method = false;
        // By name. The first one that has the path answers.
        for server in state.servers.values() {
            match server.answer(request) {
                Answer::Pending(answer) => return Some(answer),
                Answer::WrongMethod => wrong_method = true,
                Answer::NotMine => {}
            }
        }
        wrong_method.then(|| {
            let text = format!("no plugin has {} {}", request.method, request.path);
            let response = server::plain(405, text);
            Box::pin(std::future::ready(response)) as Pin<Box<dyn Future<Output = _> + Send>>
        })
    }
}

impl Plugin {
    /// The module for one side, as a file or as a folder with an init file.
    fn side(&self, side: &str) -> Option<PathBuf> {
        let names = ["luau", "lua"]
            .into_iter()
            .flat_map(|ext| [format!("{side}.{ext}"), format!("{side}/init.{ext}")]);
        names
            .map(|name| self.folder.join(name))
            .find(|file| file.is_file())
    }

    /// The files that the server's side may use.
    fn for_server<'a>(&self, files: &'a [CodeFile]) -> Vec<&'a CodeFile> {
        let studio = self.folder.join("studio");
        let is_studio =
            |file: &Path| file.starts_with(&studio) || (file.with_extension("") == studio);
        files.iter().filter(|(file, ..)| !is_studio(file)).collect()
    }

    /// Only of its code, so that a plugin can keep its data next to it.
    fn fingerprint(&self) -> Vec<CodeFile> {
        let is_code = |path: &Path| {
            path.extension()
                .is_some_and(|ext| ext == "luau" || ext == "lua")
        };
        WalkDir::new(&self.folder)
            .sort_by_file_name()
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| is_code(entry.path()))
            .filter_map(|entry| {
                let metadata = entry.metadata().ok()?;
                let modified = metadata.modified().ok();
                Some((entry.into_path(), metadata.len(), modified))
            })
            .collect()
    }
}

/// Everything that evi adds to the game's tree: require aliases, and with plugins
/// the module behind `@evi`.
pub fn tree_hook(config: &EviConfig, project_root: PathBuf) -> TreeHook {
    let src_dirs = config.project.src_dirs.clone();
    let mut configured = config.configured_aliases();
    if config.plugins.is_empty() {
        return aliases::tree_hook(project_root, src_dirs, configured);
    }
    if !aliases::is_taken(GAME_ALIAS, &configured, &project_root, &src_dirs) {
        configured.insert(GAME_ALIAS.to_string(), game::alias_target());
    }
    aliases::chain(
        Arc::new(game::add_to),
        aliases::tree_hook(project_root, src_dirs, configured),
    )
}

/// What analysis has to know for plugins and for the game to use them: the types
/// of `@evi`, and of `@lune/fs` and the like.
pub fn analysis_aliases(
    config: &EviConfig,
    project_root: &Path,
) -> Result<BTreeMap<String, String>> {
    let mut found = BTreeMap::new();
    if config.plugins.is_empty() {
        return Ok(found);
    }
    let configured = config.configured_aliases();
    let src_dirs = &config.project.src_dirs;
    let mut add = |name: &str, path: PathBuf| {
        if !aliases::is_taken(name, &configured, project_root, src_dirs) {
            let path = path.display().to_string().replace('\\', "/");
            found.insert(name.to_string(), path);
        }
    };
    add(GAME_ALIAS, game::types_file()?);
    add(LUNE_ALIAS, lune_types()?);
    Ok(found)
}

fn lune_types() -> Result<PathBuf> {
    let folder = std::env::temp_dir().join("evi-lune-types");
    for library in LuneStandardLibrary::ALL {
        let file = folder.join(library.name()).with_extension("luau");
        crate::tools::luau_lsp::write_shared(&file, &library.typedefs())?;
    }
    Ok(folder)
}
