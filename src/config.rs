use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

pub const DEFAULT_CONFIG_FILE: &str = "evi.toml";

/// First line of the template from where on it is about assets.
pub const ASSETS_TEMPLATE_START: &str = "# Files in this folder are ready to use in Studio";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct EviConfig {
    pub project: ProjectConfig,
    pub studio: StudioConfig,
    pub bridge: BridgeConfig,
    pub checks: ChecksConfig,
    pub tools: ToolsConfig,
    pub rustudio: RustudioConfig,
    pub test: TestConfig,
    /// Files that evi makes available to the game. Off without the section.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assets: Option<AssetsConfig>,
    pub rbx: RbxConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectConfig {
    pub name: String,
    pub rojo_project: PathBuf,
    pub sourcemap_path: PathBuf,
    pub build_output: PathBuf,
    pub src_dirs: Vec<PathBuf>,
    pub place_file: Option<PathBuf>,
    pub place_id: Option<u64>,
    pub universe_id: Option<u64>,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            name: "roblox-project".to_string(),
            rojo_project: PathBuf::from("default.project.json"),
            sourcemap_path: PathBuf::from("sourcemap.json"),
            build_output: PathBuf::from("build/game.rbxl"),
            src_dirs: vec![PathBuf::from("src")],
            place_file: None,
            place_id: None,
            universe_id: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct StudioConfig {
    pub auto_open: bool,
    /// Make the Studio instance opened by `evi dev` connect to its dev server
    /// automatically. Only applies to local place files.
    pub auto_connect: bool,
    pub bin: Option<PathBuf>,
    pub args: Vec<String>,
    /// Studio's content folder, which `rbxasset://` paths are loaded from. evi
    /// finds it by itself in the usual places.
    pub content: Option<PathBuf>,
}

impl Default for StudioConfig {
    fn default() -> Self {
        Self {
            auto_open: false,
            auto_connect: true,
            bin: None,
            args: Vec::new(),
            content: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BridgeConfig {
    pub enabled: bool,
    pub listen_host: String,
    pub listen_port: u16,
    pub upstream_port: u16,
    pub format_on_write: bool,
    pub lint_on_sync: bool,
    pub intercept_open: bool,
    pub syncback: bool,
}

impl Default for BridgeConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            listen_host: "127.0.0.1".to_string(),
            listen_port: 34872,
            upstream_port: 34873,
            format_on_write: false,
            lint_on_sync: false,
            intercept_open: true,
            syncback: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ChecksConfig {
    pub fmt: bool,
    pub lint: bool,
    pub sourcemap: bool,
    pub analyze: bool,
}

impl Default for ChecksConfig {
    fn default() -> Self {
        Self {
            fmt: true,
            lint: true,
            sourcemap: true,
            analyze: true,
        }
    }
}

/// Rustudio is installed by the user, not by evi, so there is no `enabled`
/// or version here: evi uses whichever Rustudio it discovers.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RustudioConfig {
    /// Path or command name of the Rustudio binary. When unset, evi checks
    /// `EVI_RUSTUDIO`, then `PATH`, then Rustudio's default install locations.
    pub bin: Option<PathBuf>,
    /// Extra arguments passed to every Rustudio invocation.
    pub args: Vec<String>,
}

/// Settings for `evi test`. Jest's own options, such as `testMatch` or
/// `setupFiles`, belong in the project's `jest.config.luau`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TestConfig {
    /// Jest to test with. When unset, evi uses the project's own Jest if the
    /// place has one and the bundled one otherwise. `"bundled"` always uses
    /// the bundled one, `"game.ReplicatedStorage.DevPackages.Jest"` names a
    /// Jest in the place, and any other value is a model file, project file or
    /// directory to put in the place instead of the bundled Jest.
    pub jest: Option<String>,
    /// Seconds of Play before the run is stopped.
    pub timeout: f32,
    /// Let the game's own scripts run alongside the tests.
    pub run_scripts: bool,
    pub coverage: CoverageConfig,
}

impl Default for TestConfig {
    fn default() -> Self {
        Self {
            jest: None,
            timeout: 60.0,
            run_scripts: false,
            coverage: CoverageConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct CoverageConfig {
    pub enabled: bool,
    /// Where file reports are written.
    pub directory: PathBuf,
    pub reporters: Vec<CoverageReporter>,
    /// Globs of files to report even when no test loads them. When empty, the
    /// report lists the files that the tests loaded.
    pub include: Vec<String>,
    /// Globs of files to leave out.
    pub exclude: Vec<String>,
    pub threshold: CoverageThreshold,
}

impl Default for CoverageConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            directory: PathBuf::from("coverage"),
            reporters: vec![CoverageReporter::Text, CoverageReporter::Lcov],
            include: Vec::new(),
            exclude: Vec::new(),
            threshold: CoverageThreshold::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
pub enum CoverageReporter {
    /// Table in the terminal.
    Text,
    /// Totals in the terminal.
    TextSummary,
    /// lcov.info
    Lcov,
    /// Istanbul's coverage-final.json
    Json,
    /// Istanbul's coverage-summary.json
    JsonSummary,
}

/// Lowest accepted percentages. A run below one of them fails.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct CoverageThreshold {
    pub statements: Option<f64>,
    pub branches: Option<f64>,
    pub functions: Option<f64>,
    pub lines: Option<f64>,
}

/// Settings for the images, sounds and other files that the game uses.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AssetsConfig {
    /// Folder with the asset files, or a glob such as `assets/**/*.png`.
    pub path: String,
    /// The Luau module that names them. evi writes it, Git should ignore it.
    pub output: PathBuf,
    pub style: AssetStyle,
    /// Keep file extensions in the names.
    pub extensions: bool,
    /// Use `Content` values instead of strings.
    pub content: bool,
    /// Also write a `.d.ts` file next to the module.
    pub typescript: bool,
    /// Fill transparent pixels with nearby colors, for clean edges in Studio.
    pub bleed: bool,
    /// Assets that are already on Roblox and have no file here.
    pub existing: BTreeMap<String, u64>,
    /// More than one folder, each with a module of its own. When this is set,
    /// `path`, `output` and `existing` above are not used.
    pub inputs: BTreeMap<String, AssetInput>,
}

impl Default for AssetsConfig {
    fn default() -> Self {
        Self {
            path: "assets".to_string(),
            output: PathBuf::from("src/shared/assets.luau"),
            style: AssetStyle::Nested,
            extensions: false,
            content: false,
            typescript: false,
            bleed: true,
            existing: BTreeMap::new(),
            inputs: BTreeMap::new(),
        }
    }
}

impl AssetsConfig {
    /// Every folder and the module that it goes into.
    pub fn inputs(&self) -> Vec<AssetInput> {
        if self.inputs.is_empty() {
            vec![AssetInput {
                path: self.path.clone(),
                output: self.output.clone(),
                bleed: None,
                existing: self.existing.clone(),
            }]
        } else {
            self.inputs.values().cloned().collect()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetInput {
    pub path: String,
    pub output: PathBuf,
    /// Overrides `bleed` of [assets].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bleed: Option<bool>,
    #[serde(default)]
    pub existing: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssetStyle {
    /// Folders become tables: `assets.ui.coin`.
    Nested,
    /// One table with paths as keys: `assets["ui/coin"]`.
    Flat,
}

/// The game's side on Roblox.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct RbxConfig {
    /// Who owns the game, and so who its assets belong to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator: Option<Creator>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Creator {
    #[serde(rename = "type")]
    pub kind: CreatorType,
    pub id: u64,
}

impl fmt::Display for Creator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let kind = match self.kind {
            CreatorType::User => "user",
            CreatorType::Group => "group",
        };
        write!(f, "{kind}:{}", self.id)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CreatorType {
    User,
    Group,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolsConfig {
    pub rojo: ToolEntry,
    pub selene: ToolEntry,
    pub wally: ToolEntry,
    pub asphalt: ToolEntry,
    pub luau_lsp: ToolEntry,
    pub stylua: ToolEntry,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolEntry {
    pub enabled: bool,
    pub bin: Option<PathBuf>,
    pub args: Vec<String>,
}

impl Default for ToolEntry {
    fn default() -> Self {
        Self {
            enabled: true,
            bin: None,
            args: Vec::new(),
        }
    }
}

impl EviConfig {
    /// Load configuration from an explicit path or ./evi.toml if it exists.
    pub fn load(explicit_path: Option<&Path>) -> Result<(Self, Option<PathBuf>)> {
        let candidate = match explicit_path {
            Some(path) => Some(path.to_path_buf()),
            None => {
                let default_path = PathBuf::from(DEFAULT_CONFIG_FILE);
                if default_path.exists() {
                    Some(default_path)
                } else {
                    None
                }
            }
        };

        let Some(path) = candidate else {
            return Ok((Self::default(), None));
        };

        let raw = fs::read_to_string(&path)
            .with_context(|| format!("failed to read config file {}", path.display()))?;
        let parsed: Self = toml::from_str(&raw)
            .with_context(|| format!("failed to parse config file {}", path.display()))?;
        Ok((parsed, Some(path)))
    }
}

pub fn render_default_toml(project_name: &str, rojo_project: &str) -> String {
    format!(
        r#"[project]
name = "{project_name}"
rojo_project = "{rojo_project}"
sourcemap_path = "sourcemap.json"
build_output = "build/game.rbxl"
src_dirs = ["src"]
# place_file = "build/game.rbxl"
# place_id = 0
# universe_id = 0

[studio]
auto_open = false
auto_connect = true
# bin = "vinegar"
args = []

[bridge]
enabled = true
listen_host = "127.0.0.1"
listen_port = 34872
upstream_port = 34873
format_on_write = false
lint_on_sync = false
intercept_open = true
syncback = true

[checks]
fmt = true
lint = true
sourcemap = true
analyze = true

[tools.rojo]
enabled = true
args = []

[tools.selene]
enabled = true
args = []

[tools.wally]
enabled = true
args = []

[tools.asphalt]
enabled = true
args = []

[tools.luau_lsp]
enabled = true
args = []

[tools.stylua]
enabled = true
args = []

# Rustudio is installed separately and discovered automatically.
[rustudio]
# bin = "rustudio"
args = []

[test]
# jest = "game.ReplicatedStorage.DevPackages.Jest"
timeout = 60
run_scripts = false

[test.coverage]
enabled = false
directory = "coverage"
reporters = ["text", "lcov"]
include = []
exclude = []

# [test.coverage.threshold]
# statements = 80

# Files in this folder are ready to use in Studio: `assets/ui/coin.png` is
# `ui.coin` in the module that evi writes to `output`.
[assets]
path = "assets"
output = "src/shared/assets.luau"

# Who owns the game on Roblox. Assets are uploaded to them.
# [rbx]
# creator = {{ type = "group", id = 0 }}
"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_template_parses() {
        let template = render_default_toml("demo", "default.project.json");
        let parsed: EviConfig = toml::from_str(&template).expect("default template should parse");
        assert_eq!(parsed.project.name, "demo");
        assert_eq!(parsed.bridge.listen_port, 34872);
        assert_eq!(parsed.bridge.upstream_port, 34873);
        assert!(parsed.tools.rojo.enabled);
        assert!(parsed.rustudio.bin.is_none());
        assert!(parsed.rustudio.args.is_empty());
        let assets = parsed.assets.expect("assets are on by default");
        assert_eq!(assets.path, AssetsConfig::default().path);
        assert_eq!(assets.output, AssetsConfig::default().output);
        assert!(parsed.rbx.creator.is_none());
        assert!(parsed.test.jest.is_none());
        assert_eq!(parsed.test.timeout, 60.0);
        assert_eq!(
            parsed.test.coverage.reporters,
            [CoverageReporter::Text, CoverageReporter::Lcov]
        );
    }

    #[test]
    fn test_section_parses() {
        let parsed: EviConfig = toml::from_str(
            "[test]\njest = \"bundled\"\n\n[test.coverage]\nreporters = [\"json-summary\"]\n\n\
             [test.coverage.threshold]\nbranches = 70\nlines = 82.5\n",
        )
        .expect("parse");
        assert_eq!(parsed.test.jest.as_deref(), Some("bundled"));
        assert_eq!(
            parsed.test.coverage.reporters,
            [CoverageReporter::JsonSummary]
        );
        assert_eq!(parsed.test.coverage.threshold.branches, Some(70.0));
        assert_eq!(parsed.test.coverage.threshold.lines, Some(82.5));
        assert_eq!(parsed.test.coverage.threshold.statements, None);
    }

    #[test]
    fn assets_need_the_section() {
        let parsed: EviConfig = toml::from_str("[project]\nname = \"demo\"\n").expect("parse");
        assert!(parsed.assets.is_none());

        let parsed: EviConfig = toml::from_str(
            "[assets]\n[assets.inputs.ui]\npath = \"ui\"\noutput = \"src/ui.luau\"\n\n\
             [rbx]\ncreator = { type = \"group\", id = 7 }\n",
        )
        .expect("parse");
        let inputs = parsed.assets.expect("assets").inputs();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].path, "ui");
        let creator = parsed.rbx.creator.expect("creator");
        assert_eq!(creator.to_string(), "group:7");
    }

    #[test]
    fn rustudio_section_is_optional() {
        let parsed: EviConfig = toml::from_str("[project]\nname = \"demo\"\n").expect("parse");
        assert!(parsed.rustudio.bin.is_none());

        let parsed: EviConfig =
            toml::from_str("[rustudio]\nbin = \"/opt/rustudio/rustudio\"\n").expect("parse");
        assert_eq!(
            parsed.rustudio.bin.as_deref(),
            Some(Path::new("/opt/rustudio/rustudio"))
        );
    }
}
