//! Finds the asset files of a project.

use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use globset::{GlobBuilder, GlobMatcher};
use walkdir::WalkDir;

/// Text formats, whose line endings Git may change on Windows.
const TEXT_EXTENSIONS: &[&str] = &["svg", "rbxmx", "gltf"];
const IMAGE_EXTENSIONS: &[&str] = &["png", "svg", "jpg", "jpeg", "bmp", "tga"];
const MODEL_EXTENSIONS: &[&str] = &["rbxm", "rbxmx", "fbx", "gltf", "glb"];

/// A folder of assets, optionally narrowed down by a glob.
pub struct Source {
    pub root: PathBuf,
    matcher: Option<GlobMatcher>,
}

impl Source {
    /// Parse the `path` of an input: a folder, or a glob whose leading folders
    /// without wildcards are the root.
    pub fn parse(path: &str) -> Result<Self> {
        let path = path.trim_end_matches('/');
        if path.is_empty() {
            bail!("the path of [rbx.assets] is empty");
        }
        let is_glob = |text: &str| text.contains(['*', '?', '[', '{']);
        if !is_glob(path) {
            return Ok(Self {
                root: PathBuf::from(path),
                matcher: None,
            });
        }
        let root: PathBuf = path.split('/').take_while(|part| !is_glob(part)).collect();
        if root.as_os_str().is_empty() {
            bail!("the path of [rbx.assets] has to start with a folder, not {path}");
        }
        let matcher = GlobBuilder::new(path)
            .literal_separator(true)
            .build()
            .with_context(|| format!("invalid glob in [rbx.assets]: {path}"))?
            .compile_matcher();
        Ok(Self {
            root,
            matcher: Some(matcher),
        })
    }

    /// Every asset file, in a stable order.
    pub fn files(&self) -> Vec<PathBuf> {
        WalkDir::new(&self.root)
            .sort_by_file_name()
            .into_iter()
            .filter_map(|entry| entry.ok())
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| entry.into_path())
            .filter(|path| extension(path).is_some_and(|ext| is_supported(&ext)))
            .filter(|path| {
                self.matcher
                    .as_ref()
                    .is_none_or(|matcher| matcher.is_match(path))
            })
            .collect()
    }

    /// What the files look like from the outside, to notice changes cheaply.
    pub fn fingerprint(&self) -> Vec<(PathBuf, u64, Option<SystemTime>)> {
        self.files()
            .into_iter()
            .map(|path| {
                let meta = fs::metadata(&path).ok();
                let len = meta.as_ref().map_or(0, |meta| meta.len());
                (path, len, meta.and_then(|meta| meta.modified().ok()))
            })
            .collect()
    }
}

pub struct AssetFile {
    pub path: PathBuf,
    /// Path below the root with forward slashes, such as `ui/coin.png`.
    pub name: String,
    /// Lowercase extension.
    pub extension: String,
    /// Identifies the contents, in `evi.lock` and in the content folder.
    pub hash: String,
}

impl AssetFile {
    pub fn read(root: &Path, path: PathBuf) -> Result<Self> {
        let extension = extension(&path).unwrap_or_default();
        let name = path
            .strip_prefix(root)
            .unwrap_or(&path)
            .components()
            .filter_map(|part| match part {
                Component::Normal(part) => part.to_str(),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("/");
        let data = fs::read(&path).with_context(|| format!("failed to read {}", path.display()))?;
        Ok(Self {
            hash: hash(&extension, &data),
            path,
            name,
            extension,
        })
    }

    pub fn is_image(&self) -> bool {
        IMAGE_EXTENSIONS.contains(&self.extension.as_str())
    }

    /// Studio only loads models and animations by their ID on Roblox.
    pub fn is_model(&self) -> bool {
        MODEL_EXTENSIONS.contains(&self.extension.as_str())
    }
}

/// Hash a file's contents. Line endings don't count in text formats, so a
/// Windows checkout has the same assets as any other.
pub fn hash(extension: &str, data: &[u8]) -> String {
    let normalized;
    let mut data = data;
    if TEXT_EXTENSIONS.contains(&extension) && data.windows(2).any(|pair| pair == b"\r\n") {
        normalized = strip_carriage_returns(data);
        data = &normalized;
    }
    asphalt::hash::Hash::new_from_bytes(data).to_string()
}

fn strip_carriage_returns(data: &[u8]) -> Vec<u8> {
    data.iter()
        .enumerate()
        .filter(|(index, byte)| !(**byte == b'\r' && data.get(index + 1) == Some(&b'\n')))
        .map(|(_, byte)| *byte)
        .collect()
}

fn extension(path: &Path) -> Option<String> {
    path.extension()?.to_str().map(str::to_ascii_lowercase)
}

fn is_supported(extension: &str) -> bool {
    asphalt::asset::is_supported_extension(OsStr::new(extension))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_endings_only_matter_in_binary_files() {
        assert_eq!(
            hash("svg", b"<svg>\r\n</svg>"),
            hash("svg", b"<svg>\n</svg>")
        );
        assert_ne!(hash("png", b"a\r\nb"), hash("png", b"a\nb"));
        // The hash of a file without carriage returns is Asphalt's, so IDs from
        // an Asphalt lockfile stay valid.
        assert_eq!(
            hash("png", b"evi"),
            asphalt::hash::Hash::new_from_bytes(b"evi").to_string()
        );
    }

    #[test]
    fn a_path_is_a_folder_or_a_glob() {
        let folder = Source::parse("assets/").expect("folder");
        assert_eq!(folder.root, Path::new("assets"));
        assert!(folder.matcher.is_none());

        let glob = Source::parse("assets/ui/**/*.{png,svg}").expect("glob");
        assert_eq!(glob.root, Path::new("assets/ui"));
        let matcher = glob.matcher.expect("matcher");
        assert!(matcher.is_match("assets/ui/icons/coin.png"));
        assert!(!matcher.is_match("assets/ui/theme.ogg"));

        assert!(Source::parse("**/*.png").is_err());
        assert!(Source::parse("").is_err());
    }
}
