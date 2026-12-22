//! Makes the files in a project's assets folder available to the game.
//!
//! evi writes a Luau module with a value for every file. While working on the
//! game, a file that isn't on Roblox yet has the path of a local copy, so it
//! works in Studio and Rustudio right away and without an API key. A place that
//! is built to be published only ever has IDs.
//!
//! Asphalt prepares the images. The rest is evi's own, so that Asphalt's
//! configuration and lockfile stay out of the way.

pub mod codegen;
mod content;
pub mod scan;
pub mod upload;
mod watch;

use std::fs;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use anyhow::{Context, Result, bail};

use crate::config::{AssetInput, AssetsConfig, EviConfig};
use crate::lock::{LOCK_FILE, Lock};
use crate::studio;
use crate::tools::stylua::StyluaRunner;
use codegen::Module;
use content::LocalCopy;
use scan::{AssetFile, Source};

pub use watch::watch;

/// How many files to name in a message before only counting them.
const MAX_LISTED: usize = 10;

/// The values that go into the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Values {
    /// IDs, and local paths for files that aren't on Roblox.
    Local,
    /// Local paths wherever one works. Rustudio may not be signed in to Roblox.
    LocalFirst,
    /// Only IDs.
    Uploaded,
}

/// One folder of assets with the module that it goes into.
struct Input {
    settings: AssetInput,
    source: Source,
    files: Vec<AssetFile>,
}

/// The project's assets as they are on disk right now.
struct Assets<'a> {
    config: &'a EviConfig,
    settings: &'a AssetsConfig,
    lock: Lock,
    inputs: Vec<Input>,
}

impl<'a> Assets<'a> {
    /// `None` when evi.toml has no [assets].
    fn load(config: &'a EviConfig) -> Result<Option<Self>> {
        let Some(settings) = &config.assets else {
            return Ok(None);
        };
        let inputs = settings
            .inputs()
            .into_iter()
            .map(|settings| {
                codegen::check_output("[assets]", &settings.output)?;
                let source = Source::parse(&settings.path)?;
                let files = source
                    .files()
                    .into_iter()
                    .map(|path| AssetFile::read(&source.root, path))
                    .collect::<Result<_>>()?;
                Ok(Input {
                    settings,
                    source,
                    files,
                })
            })
            .collect::<Result<_>>()?;
        Ok(Some(Self {
            config,
            settings,
            lock: Lock::load(Path::new(LOCK_FILE))?,
            inputs,
        }))
    }

    fn id(&self, file: &AssetFile) -> Option<u64> {
        self.lock.asset(self.config.rbx.creator, &file.hash)
    }

    fn bleed(&self, input: &Input) -> bool {
        input.settings.bleed.unwrap_or(self.settings.bleed)
    }

    /// The files that only exist here, with the ones that Studio can't load
    /// from here split off.
    fn not_uploaded(&self) -> (Vec<&AssetFile>, Vec<&AssetFile>) {
        self.inputs
            .iter()
            .flat_map(|input| &input.files)
            .filter(|file| self.id(file).is_none())
            .partition(|file| !file.is_model())
    }

    /// Write the module of every folder.
    fn write_modules(&self, values: Values) -> Result<()> {
        let options = codegen::Options {
            style: self.settings.style,
            extensions: self.settings.extensions,
            content: self.settings.content,
        };

        for input in &self.inputs {
            let output = &input.settings.output;
            // Nothing asked for a module when there is no folder to describe.
            if input.files.is_empty()
                && input.settings.existing.is_empty()
                && !input.source.root.is_dir()
                && !output.exists()
            {
                continue;
            }

            let bleed = self.bleed(input);
            let mut module = Module::new();
            let mut has_local = false;
            for file in &input.files {
                let local = (!file.is_model()).then(|| LocalCopy { file, bleed }.uri());
                let uploaded = self.id(file).map(|id| format!("rbxassetid://{id}"));
                let value = match values {
                    Values::Local => uploaded.or(local),
                    Values::LocalFirst => local.or(uploaded),
                    Values::Uploaded => uploaded,
                };
                let value = value.unwrap_or_default();
                has_local |= value.starts_with("rbxasset://");
                module.insert(&options, &file.name, value)?;
            }
            for (name, id) in &input.settings.existing {
                module.insert(&options, name, format!("rbxassetid://{id}"))?;
            }

            let luau = module.to_luau(&options, has_local);
            write_module(self.config, output, luau)?;
            if self.settings.typescript {
                write_if_changed(
                    &output.with_extension("d.ts"),
                    &module.to_typescript(&options),
                )?;
            }
        }
        Ok(())
    }

    /// The local copies that the modules refer to.
    fn copies(&self, values: Values) -> Vec<LocalCopy<'_>> {
        self.inputs
            .iter()
            .flat_map(|input| {
                let bleed = self.bleed(input);
                input
                    .files
                    .iter()
                    .map(move |file| LocalCopy { file, bleed })
            })
            .filter(|copy| !copy.file.is_model())
            .filter(|copy| values == Values::LocalFirst || self.id(copy.file).is_none())
            .collect()
    }
}

fn working_values(config: &EviConfig) -> Values {
    if studio::launches_rustudio(&config.studio, &config.rustudio) {
        Values::LocalFirst
    } else {
        Values::Local
    }
}

/// Bring the asset modules up to date for working on the game.
pub fn refresh(config: &EviConfig) -> Result<()> {
    match Assets::load(config)? {
        Some(assets) => assets.write_modules(working_values(config)),
        None => Ok(()),
    }
}

/// Like [`refresh`], and put the files where Studio and Rustudio load them from.
pub fn install(config: &EviConfig) -> Result<()> {
    let Some(assets) = Assets::load(config)? else {
        return Ok(());
    };
    let values = working_values(config);
    let content_dirs = studio::content_dirs(&config.studio);
    content::install(&assets.copies(values), &content_dirs);
    content::remove_old(&content_dirs);
    assets.write_modules(values)
}

/// Run `build` while the asset modules only have Roblox IDs in them, so that no
/// local path can end up in a place that players join.
pub fn with_uploaded_values(config: &EviConfig, build: impl FnOnce() -> Result<()>) -> Result<()> {
    let Some(assets) = Assets::load(config)? else {
        return build();
    };
    let (local, unusable) = assets.not_uploaded();
    let missing: Vec<_> = local.into_iter().chain(unusable).collect();
    if !missing.is_empty() {
        bail!(
            "{} not on Roblox yet:\n{}\nPlayers can't load files from your computer, so run `evi rbx \
             sync` first. To build a place that only you open, use `evi build --local`.",
            if missing.len() == 1 {
                "1 asset is".to_string()
            } else {
                format!("{} assets are", missing.len())
            },
            list(&missing)
        );
    }
    let result = assets
        .write_modules(Values::Uploaded)
        .and_then(|()| build());
    let restored = assets.write_modules(working_values(config));
    result.and(restored)
}

/// Read an image that belongs to something else than the game's code, such as
/// the icon of a product. Returns the hash of the file and a PNG for Roblox.
pub fn read_image(path: &Path) -> Result<(String, Vec<u8>)> {
    let file = AssetFile::read(path, path.to_path_buf())?;
    if !file.is_image() {
        bail!("it isn't an image");
    }
    let fonts = content::fonts_for([&file]);
    let image = content::prepare(&file, true, &fonts)?;
    Ok((file.hash, image.data.to_vec()))
}

fn list(files: &[&AssetFile]) -> String {
    list_lines(
        files
            .iter()
            .map(|file| format!("  {}", file.path.display()))
            .collect(),
    )
}

/// Join lines, and only count the ones that would fill the terminal.
fn list_lines(mut lines: Vec<String>) -> String {
    if lines.len() > MAX_LISTED {
        let rest = lines.len() - MAX_LISTED;
        lines.truncate(MAX_LISTED);
        lines.push(format!("  and {rest} more"));
    }
    lines.join("\n")
}

/// Do `work` for every item on all cores. The results are in the same order.
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    let workers = thread::available_parallelism().map_or(1, |count| count.get());
    thread::scope(|scope| {
        for _ in 0..workers.min(items.len()) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else {
                        break;
                    };
                    *results[index].lock().unwrap() = Some(work(item));
                }
            });
        }
    });
    results
        .into_iter()
        .map(|result| result.into_inner().unwrap().expect("every item was done"))
        .collect()
}

/// Write a generated Luau module in the project's own style, or `evi check`
/// would complain about it.
pub fn write_module(config: &EviConfig, output: &Path, luau: String) -> Result<()> {
    let mut luau = luau;
    if config.tools.stylua.enabled {
        match StyluaRunner::default().format_text(output, &luau, None) {
            Ok(Some(formatted)) => luau = formatted,
            Ok(None) => {}
            Err(err) => tracing::debug!("{err:#}"),
        }
    }
    write_if_changed(output, &luau)
}

/// Leave an unchanged file alone, so that Rojo and editors don't reload it.
fn write_if_changed(path: &Path, contents: &str) -> Result<()> {
    if fs::read(path).is_ok_and(|current| current == contents.as_bytes()) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    fs::write(path, contents).with_context(|| format!("failed to write {}", path.display()))
}
