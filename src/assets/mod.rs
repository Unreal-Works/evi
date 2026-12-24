//! Makes the files in a project's assets folder available to the game.
//!
//! The module that evi writes has a value for every file. While working on the
//! game, a file that isn't on Roblox yet has the path of a local copy, so it
//! works in Studio and Rustudio right away and without an API key. A place that
//! is built to be published only ever has IDs.
//!
//! Asphalt prepares the images. The rest is evi's own, so that Asphalt's
//! configuration and lockfile stay out of the way.

pub mod codegen;
pub mod content;
pub mod scan;
pub mod upload;
mod watch;

use std::path::{Path, PathBuf};

use anyhow::{Result, bail};

use crate::config::{AssetInput, AssetsConfig, EviConfig};
use crate::lock::{LOCK_FILE, Lock};
use crate::studio;
use codegen::Names;
use content::LocalCopy;
use scan::{AssetFile, Source};

pub use watch::watch;

/// How many files to name in a message before only counting them.
const MAX_LISTED: usize = 10;

/// The values that go into the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Values {
    /// IDs, and local paths for files that aren't on Roblox.
    Local,
    /// Local paths wherever one works. Rustudio may not be signed in to Roblox.
    LocalFirst,
    /// Only IDs.
    Uploaded,
}

/// One folder of assets.
struct Input {
    /// The table that it goes into, unless it is the only folder.
    name: Option<String>,
    settings: AssetInput,
    source: Source,
    files: Vec<AssetFile>,
}

/// The project's assets as they are on disk right now.
pub struct Assets<'a> {
    config: &'a EviConfig,
    settings: &'a AssetsConfig,
    lock: Lock,
    inputs: Vec<Input>,
}

impl<'a> Assets<'a> {
    /// `None` when evi.toml has no [rbx.assets].
    pub fn load(config: &'a EviConfig) -> Result<Option<Self>> {
        let Some(settings) = &config.rbx.assets else {
            return Ok(None);
        };
        let inputs = settings
            .inputs()
            .into_iter()
            .map(|(name, settings)| {
                let source = Source::parse(&settings.path)?;
                let files = source
                    .files()
                    .into_iter()
                    .map(|path| AssetFile::read(&source.root, path))
                    .collect::<Result<_>>()?;
                Ok(Input {
                    name,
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

    /// Whether there is no folder to describe yet.
    pub fn is_missing(&self) -> bool {
        self.inputs.iter().all(|input| {
            input.files.is_empty()
                && input.settings.existing.is_empty()
                && !input.source.root.is_dir()
        })
    }

    /// The table with a value for every asset.
    pub fn table(&self, values: Values) -> Result<Table> {
        let options = codegen::Options {
            style: self.settings.style,
            extensions: self.settings.extensions,
        };
        let mut all = Names::default();
        let mut has_local = false;

        for input in &self.inputs {
            let bleed = self.bleed(input);
            let mut names = Names::default();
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
                names.insert(&options, &file.name, value)?;
            }
            for (name, id) in &input.settings.existing {
                names.insert(&options, name, format!("rbxassetid://{id}"))?;
            }
            match &input.name {
                Some(name) => all.nest(name.clone(), names),
                None => all = names,
            }
        }
        Ok(Table {
            names: all,
            content: self.settings.content,
            has_local,
        })
    }

    /// Put the files that the module refers to where Studio and Rustudio load them
    /// from.
    pub fn install(&self, values: Values, content_dirs: &[PathBuf]) {
        content::install(&self.copies(values), content_dirs);
    }

    /// Stop when players would get a file that is only on this computer.
    pub fn require_uploaded(&self) -> Result<()> {
        let (local, unusable) = self.not_uploaded();
        let missing: Vec<_> = local.into_iter().chain(unusable).collect();
        if missing.is_empty() {
            return Ok(());
        }
        bail!(
            "{} not on Roblox yet:\n{}\nPlayers can't load files from your computer, so run `evi rbx \
             sync` first. To build a place that only you open, use `evi build --local`.",
            if missing.len() == 1 {
                "1 asset is".to_string()
            } else {
                format!("{} assets are", missing.len())
            },
            list(&missing)
        )
    }

    /// The local copies that the module refers to.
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

/// The assets as a part of the module that evi writes.
pub struct Table {
    names: Names,
    content: bool,
    /// Whether some of them are only on this computer.
    pub has_local: bool,
}

impl Table {
    pub fn to_luau(&self, depth: usize) -> String {
        self.names.to_luau(self.content, depth)
    }

    pub fn to_typescript(&self, depth: usize) -> String {
        self.names.to_typescript(self.content, depth)
    }
}

/// What the assets are while working on the game.
pub fn working_values(config: &EviConfig) -> Values {
    if studio::launches_rustudio(&config.studio, &config.rustudio) {
        Values::LocalFirst
    } else {
        Values::Local
    }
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
