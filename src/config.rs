use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use clap::ValueEnum;
use schemars::{JsonSchema, Schema, SchemaGenerator, json_schema};
use serde::{Deserialize, Serialize};

pub const DEFAULT_CONFIG_FILE: &str = "evi.toml";

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct EviConfig {
    /// The project's files, and its place on Roblox.
    pub project: ProjectConfig,
    /// What goes into places for players.
    pub build: BuildConfig,
    /// Require aliases for Studio and analysis, such as `utils = "modules/utils"`.
    /// Folders inside `src_dirs` and installed Wally packages are added
    /// automatically under their own names.
    pub aliases: BTreeMap<String, String>,
    /// How `evi dev` opens Roblox Studio.
    pub studio: StudioConfig,
    /// The server that Studio connects to in `evi dev`.
    pub bridge: BridgeConfig,
    /// The steps of `evi check`.
    pub checks: ChecksConfig,
    /// What would otherwise be in stylua.toml, under the same names.
    #[schemars(schema_with = "crate::schema::fmt")]
    pub fmt: toml::Table,
    /// What would otherwise be in selene.toml, under the same names.
    #[schemars(schema_with = "crate::schema::lint")]
    pub lint: toml::Table,
    /// Settings for types, in `evi analyze` and the editor.
    pub analyze: AnalyzeConfig,
    /// How to run each tool in evi.
    pub tools: ToolsConfig,
    /// Rustudio, which is installed separately.
    pub rustudio: RustudioConfig,
    /// Settings for `evi test`.
    pub test: TestConfig,
    /// What the game has on Roblox, and the module that names it.
    pub rbx: RbxConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ProjectConfig {
    /// The Rojo project file, which says what goes where in the game.
    pub rojo_project: PathBuf,
    /// The sourcemap for analysis when there is no Rojo project to make one from.
    pub sourcemap_path: PathBuf,
    /// Where `evi build` writes.
    pub build_output: PathBuf,
    /// What fmt, lint, analyze and coverage look at.
    pub src_dirs: Vec<PathBuf>,
    /// What `evi dev` opens instead of `build_output`.
    pub place_file: Option<PathBuf>,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            rojo_project: PathBuf::from("default.project.json"),
            sourcemap_path: PathBuf::from("sourcemap.json"),
            build_output: PathBuf::from("build/game.rbxl"),
            src_dirs: vec![PathBuf::from("src")],
            place_file: None,
        }
    }
}

/// What goes into places for players, from `evi build` and `evi rbx publish`.
/// `evi build --local` and everything else that runs the game keeps it all.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct BuildConfig {
    /// Files and folders to leave out, as in .gitignore: `*.story.luau` matches in
    /// every folder, `src/dev` only there, and `!src/dev/keep` stays.
    pub exclude: Vec<String>,
    /// Keep Wally's `DevPackages`, which are left out otherwise.
    pub dev_packages: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct StudioConfig {
    /// Open Studio with `evi dev`: true for the place on this computer, or the ID
    /// of a place on Roblox, which has to be in the game of `rbx.universe`. With
    /// -1, evi looks up the place that players of that game start in.
    pub auto_open: AutoOpen,
    /// Make the Studio instance opened by `evi dev` connect to its dev server
    /// automatically. Only applies to local place files.
    pub auto_connect: bool,
    /// The program to open instead of the installed Studio.
    pub bin: Option<PathBuf>,
    /// More arguments for Studio.
    pub args: Vec<String>,
    /// Studio's content folder, which `rbxasset://` paths are loaded from. evi
    /// finds it by itself in the usual places.
    pub content: Option<PathBuf>,
}

impl Default for StudioConfig {
    fn default() -> Self {
        Self {
            auto_open: AutoOpen::default(),
            auto_connect: true,
            bin: None,
            args: Vec::new(),
            content: None,
        }
    }
}

/// What `evi dev` opens in Studio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    untagged,
    expecting = "expected true, false, the ID of a place on Roblox, or -1 to look it up"
)]
pub enum AutoOpen {
    /// The place on this computer, or nothing.
    Local(bool),
    Place(NonZeroU64),
    /// The place that players start in.
    Start(#[schemars(schema_with = "minus_one")] MinusOne),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "i64", into = "i64")]
pub struct MinusOne;

impl TryFrom<i64> for MinusOne {
    type Error = &'static str;

    fn try_from(value: i64) -> Result<Self, Self::Error> {
        if value == -1 { Ok(Self) } else { Err("not -1") }
    }
}

impl From<MinusOne> for i64 {
    fn from(_: MinusOne) -> Self {
        -1
    }
}

fn minus_one(_: &mut SchemaGenerator) -> Schema {
    json_schema!({ "const": -1 })
}

impl Default for AutoOpen {
    fn default() -> Self {
        Self::Local(false)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct BridgeConfig {
    /// Turning this off turns `syncback` off too.
    pub enabled: bool,
    /// Address that Studio connects to.
    pub listen_host: String,
    /// Port that Studio connects to.
    pub listen_port: u16,
    /// Not used yet.
    pub upstream_port: u16,
    /// Not used yet.
    pub format_on_write: bool,
    /// Not used yet.
    pub lint_on_sync: bool,
    /// Not used yet.
    pub intercept_open: bool,
    /// Write changes from Studio to your files.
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

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ChecksConfig {
    /// Check the formatting.
    pub fmt: bool,
    /// Look for likely mistakes.
    pub lint: bool,
    /// Check types.
    pub analyze: bool,
}

impl Default for ChecksConfig {
    fn default() -> Self {
        Self {
            fmt: true,
            lint: true,
            analyze: true,
        }
    }
}

/// Rustudio is installed by the user, not by evi, so there is no `enabled`
/// or version here: evi uses whichever Rustudio it discovers.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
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
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct TestConfig {
    /// Jest to test with. When unset, evi uses the project's own Jest if the
    /// place has one and the bundled one otherwise. `"bundled"` always uses
    /// the bundled one, `"game.ReplicatedStorage.DevPackages.Jest"` names a
    /// Jest in the place, and any other value is a model file, project file or
    /// directory to put in the place instead of the bundled Jest.
    pub jest: Option<String>,
    /// Where in the DataModel evi puts the bundled Jest (or a file passed to
    /// `jest`). The first entry is a Roblox service and the last is the name of
    /// its folder. Tests require `@JestGlobals` wherever it is.
    #[schemars(length(min = 2))]
    pub jest_path: Vec<String>,
    /// Seconds of Play before the run is stopped.
    pub timeout: f32,
    /// Seconds that a test can go without a yield before it is stopped.
    pub script_timeout: f32,
    /// Let the game's own scripts run alongside the tests.
    pub run_scripts: bool,
    /// Number of Rustudio workers to run in parallel. Leave unset to choose automatically.
    pub workers: Option<usize>,
    /// Which code the tests run.
    pub coverage: CoverageConfig,
}

impl Default for TestConfig {
    fn default() -> Self {
        Self {
            jest: None,
            jest_path: crate::testing::jest::default_path(),
            timeout: 60.0,
            script_timeout: 30.0,
            run_scripts: false,
            workers: None,
            coverage: CoverageConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CoverageConfig {
    /// Collect coverage in every `evi test`.
    pub enabled: bool,
    /// Where file reports are written.
    pub directory: PathBuf,
    /// The reports to make.
    pub reporters: Vec<CoverageReporter>,
    /// Globs of files to report even when no test loads them. When empty, the
    /// report lists the files that the tests loaded.
    pub include: Vec<String>,
    /// Globs of files to leave out.
    pub exclude: Vec<String>,
    /// Lowest accepted percentages. A run below one of them fails.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, ValueEnum)]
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
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct CoverageThreshold {
    /// Lowest accepted percentage of statements.
    pub statements: Option<f64>,
    /// Lowest accepted percentage of branches.
    pub branches: Option<f64>,
    /// Lowest accepted percentage of functions.
    pub functions: Option<f64>,
    /// Lowest accepted percentage of lines.
    pub lines: Option<f64>,
}

/// Settings for the images, sounds and other files that the game uses.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AssetsConfig {
    /// Folder with the asset files, or a glob such as `assets/**/*.png`.
    pub path: String,
    /// How folders look in the module.
    pub style: AssetStyle,
    /// Keep file extensions in the names.
    pub extensions: bool,
    /// Use `Content` values instead of strings.
    pub content: bool,
    /// Fill transparent pixels with nearby colors, for clean edges in Studio.
    pub bleed: bool,
    /// Assets that are already on Roblox and have no file here.
    pub existing: BTreeMap<String, u64>,
    /// More than one folder, each in a table with a name of your own:
    /// `assets.icons`. When this is set, `path` and `existing` above are not used.
    pub inputs: BTreeMap<String, AssetInput>,
}

impl Default for AssetsConfig {
    fn default() -> Self {
        Self {
            path: "assets".to_string(),
            style: AssetStyle::Nested,
            extensions: false,
            content: false,
            bleed: true,
            existing: BTreeMap::new(),
            inputs: BTreeMap::new(),
        }
    }
}

impl AssetsConfig {
    /// Every folder, with the name of its table unless it is the only one.
    pub fn inputs(&self) -> Vec<(Option<String>, AssetInput)> {
        if self.inputs.is_empty() {
            let input = AssetInput {
                path: self.path.clone(),
                bleed: None,
                existing: self.existing.clone(),
            };
            return vec![(None, input)];
        }
        let inputs = self.inputs.clone().into_iter();
        inputs.map(|(name, input)| (Some(name), input)).collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AssetInput {
    /// Folder with the asset files, or a glob such as `assets/**/*.png`.
    pub path: String,
    /// Overrides `bleed` of [rbx.assets].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bleed: Option<bool>,
    /// Assets that are already on Roblox and have no file here.
    #[serde(default)]
    pub existing: BTreeMap<String, u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum AssetStyle {
    /// Folders become tables: `assets.ui.coin`.
    Nested,
    /// One table with paths as keys: `assets["ui/coin"]`.
    Flat,
}

/// Where evi writes the module when there are assets and `output` isn't set.
pub const DEFAULT_MODULE: &str = "src/shared/roblox.luau";

/// The game's side on Roblox.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct RbxConfig {
    /// The game, also called an experience.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub universe: Option<u64>,
    /// Who owns the game, and so who its assets belong to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub creator: Option<Creator>,
    /// The Luau module that names everything below. evi writes it, Git should
    /// ignore it. With [rbx.assets], this is `src/shared/roblox.luau` by default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<PathBuf>,
    /// Also write a `.d.ts` file next to the module.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub typescript: bool,
    /// Files that evi makes available to the game, with or without a `universe`.
    /// Off without the section.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assets: Option<AssetsConfig>,
    /// Who pays for badges past the free ones of the day: the owner of the game
    /// unless this says otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub badge_payment_source: Option<CreatorType>,
    /// Developer products, each with a key of your own.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub products: BTreeMap<String, ProductConfig>,
    /// Game passes, each with a key of your own.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub passes: BTreeMap<String, PassConfig>,
    /// Badges, each with a key of your own.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub badges: BTreeMap<String, BadgeConfig>,
    /// Settings of the game itself.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub game: Option<GameConfig>,
    /// Places besides the one that players start in, each with a key of your own.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub places: BTreeMap<String, PlaceConfig>,
    /// Pictures of the game.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thumbnails: Option<ThumbnailsConfig>,
    /// Goes in front of the name of the game and its places. Meant for copies.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name_prefix: Option<String>,
    /// Copies of the game, such as one for testing. Each has its own `universe`
    /// and can replace any other setting.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    #[schemars(with = "BTreeMap<String, serde_json::Value>")] // src/schema.rs has the rest
    pub environments: BTreeMap<String, toml::Table>,
}

/// A developer product, which players can buy again and again.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProductConfig {
    /// Name on Roblox.
    pub name: String,
    /// What players read about it on Roblox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// In Robux.
    #[schemars(range(min = 1))]
    pub price: u64,
    /// An image file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<PathBuf>,
    /// Use this one on Roblox. Only needed when evi can't find it by its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
}

/// A game pass, which players buy once.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PassConfig {
    /// Name on Roblox.
    pub name: String,
    /// What players read about it on Roblox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// In Robux.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(range(min = 1))]
    pub price: Option<u64>,
    /// A new pass with a price goes on sale unless this is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_for_sale: Option<bool>,
    /// An image file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<PathBuf>,
    /// Use this one on Roblox. Only needed when evi can't find it by its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BadgeConfig {
    /// Name on Roblox.
    pub name: String,
    /// What players read about it on Roblox.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether players can earn it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_enabled: Option<bool>,
    /// An image file. Roblox doesn't take a new badge without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon: Option<PathBuf>,
    /// Use this one on Roblox. Only needed when evi can't find it by its name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
}

/// What isn't set here stays the way it is on Roblox.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct GameConfig {
    /// Name on Roblox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// A square image file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub icon: Option<PathBuf>,
    /// What players read about it on Roblox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Devices that can play the game.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub playable_devices: Option<Vec<Device>>,
    /// Most players in one server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_players: Option<u64>,
    /// In Robux, 0 for free, or "disabled".
    #[serde(skip_serializing_if = "Option::is_none")]
    pub private_server_cost: Option<PrivateServerCost>,
}

/// Pictures of the game. An empty list leaves them the way they are.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ThumbnailsConfig {
    /// On the game's page, in this order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub game_page: Vec<ThumbnailConfig>,
    /// On Roblox's home page, where every player gets the one they are most
    /// likely to press.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub home_page: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ThumbnailConfig {
    Path(PathBuf),
    Described { image: PathBuf, alt_text: String },
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Device {
    Computer,
    Phone,
    Tablet,
    Console,
    Vr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum PrivateServerCost {
    /// In Robux, with 0 for free.
    Robux(u64),
    Word(PrivateServers),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum PrivateServers {
    Disabled,
}

/// A place besides the one that players start in.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
#[schemars(extend("required" = ["name"]))]
pub struct PlaceConfig {
    /// Name on Roblox.
    #[schemars(extend("default" = null))]
    pub name: String,
    /// What players read about it on Roblox.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Most players in one server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_size: Option<u64>,
    /// The Rojo project that `evi rbx publish` builds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<PathBuf>,
    /// A place file to publish instead.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub file: Option<PathBuf>,
    /// Make the place when the game doesn't have it. Roblox can't delete one.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub create: bool,
    /// Use this one on Roblox. Only needed when evi can't find it by its name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
}

impl RbxConfig {
    /// The module that evi writes, if the project has one.
    pub fn module(&self) -> Option<&Path> {
        let default = self.assets.as_ref().map(|_| Path::new(DEFAULT_MODULE));
        self.output.as_deref().or(default)
    }

    /// The settings for one of the environments, or for the game itself.
    pub fn environment(&self, name: Option<&str>) -> Result<Self> {
        let Some(name) = name else {
            return Ok(self.clone());
        };
        let Some(changes) = self.environments.get(name) else {
            let known: Vec<_> = self.environments.keys().map(String::as_str).collect();
            bail!(
                "evi.toml has no [rbx.environments.{name}]{}",
                match known.is_empty() {
                    true => String::new(),
                    false => format!(", only {}", known.join(", ")),
                }
            );
        };

        for setting in SAME_EVERYWHERE {
            if changes.contains_key(setting) {
                bail!(
                    "[rbx.environments.{name}] can't have its own {setting}, because every copy \
                     of the game shares one module"
                );
            }
        }

        let mut base = self.clone();
        base.environments.clear();
        // These are about the game itself. A copy has others.
        base.universe = None;
        base.products.values_mut().for_each(|item| item.id = None);
        base.passes.values_mut().for_each(|item| item.id = None);
        base.badges.values_mut().for_each(|item| item.id = None);
        base.places.values_mut().for_each(|item| item.id = None);
        let mut table = toml::Table::try_from(&base).context("failed to copy [rbx]")?;
        merge(&mut table, changes);
        let mut environment: Self = table
            .try_into()
            .with_context(|| format!("failed to read [rbx.environments.{name}]"))?;

        let Some(universe) = environment.universe else {
            bail!("[rbx.environments.{name}] needs the universe of the copy");
        };
        // Testing on the real game is what environments are there to prevent.
        let same = |other: &toml::Table| {
            other.get("universe").and_then(toml::Value::as_integer) == Some(universe as i64)
        };
        let others = self.environments.iter().filter(|(other, _)| *other != name);
        if self.universe == Some(universe) || others.map(|(_, other)| other).any(same) {
            bail!("[rbx.environments.{name}] has the universe of another copy of the game");
        }
        if let Some(prefix) = environment.name_prefix.take() {
            let game = environment
                .game
                .as_mut()
                .and_then(|game| game.name.as_mut());
            let places = environment.places.values_mut().map(|place| &mut place.name);
            for name in places.chain(game) {
                name.insert_str(0, &prefix);
            }
        }
        Ok(environment)
    }
}

/// Settings under [rbx] that an environment can't change.
pub const SAME_EVERYWHERE: [&str; 3] = ["output", "typescript", "assets"];

/// Replace settings with those of an environment, table by table.
fn merge(base: &mut toml::Table, changes: &toml::Table) {
    for (key, change) in changes {
        match (base.get_mut(key), change) {
            (Some(toml::Value::Table(base)), toml::Value::Table(change)) => merge(base, change),
            _ => {
                base.insert(key.clone(), change.clone());
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Creator {
    /// Whether a user or a group owns it.
    #[serde(rename = "type")]
    pub kind: CreatorType,
    /// ID of the user or group.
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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum CreatorType {
    User,
    Group,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default)]
pub struct ToolsConfig {
    /// Builds places and sourcemaps.
    pub rojo: ToolEntry,
    /// Lints, for `evi lint`.
    pub selene: ToolEntry,
    /// Installs packages.
    pub wally: ToolEntry,
    /// Checks types, for `evi analyze`.
    pub luau_lsp: ToolEntry,
    /// Formats, for `evi fmt`.
    pub stylua: ToolEntry,
}

/// The sections that stand in for stylua.toml and selene.toml, for reading an
/// evi.toml without minding mistakes elsewhere in it.
#[derive(Default, Deserialize)]
#[serde(default)]
pub struct StyleSections {
    pub fmt: toml::Table,
    pub lint: toml::Table,
}

impl StyleSections {
    pub fn read(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read config file {}", path.display()))?;
        toml::from_str(&raw)
            .with_context(|| format!("failed to parse config file {}", path.display()))
    }
}

/// How strict Luau is with files that don't say so themselves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LanguageMode {
    #[default]
    Strict,
    Nonstrict,
    Nocheck,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum LuauSolver {
    #[default]
    New,
    Old,
}

impl LuauSolver {
    pub fn as_flag_value(self) -> &'static str {
        match self {
            Self::New => "true",
            Self::Old => "false",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum FflagValue {
    Bool(bool),
    Int(i64),
    Str(String),
}

impl FflagValue {
    pub fn as_flag_string(&self) -> String {
        match self {
            Self::Bool(b) => b.to_string(),
            Self::Int(i) => i.to_string(),
            Self::Str(s) => s.clone(),
        }
    }
}

/// Settings for types, in `evi analyze` and the editor.
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct AnalyzeConfig {
    /// The type solver of Luau.
    pub solver: LuauSolver,
    /// Globs of files to leave out, besides those of installed packages.
    pub ignore: Vec<String>,
    /// Extra Luau FFlags.
    pub fflags: BTreeMap<String, FflagValue>,
    /// How strict Luau is with files that don't say so themselves.
    pub language_mode: LanguageMode,
    /// Luau's own lints by name, with `*` for all of them.
    pub lint: BTreeMap<String, bool>,
    /// Fail when there is one of these lints, instead of only showing it.
    pub lint_errors: bool,
    /// Names that count as defined everywhere.
    pub globals: Vec<String>,
    /// What `@name` stands for in a require.
    pub aliases: BTreeMap<String, String>,
    /// A `.luaurc` file to use instead of the settings above, from
    /// `language_mode` on. Empty for neither.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_luaurc: Option<PathBuf>,
}

/// Everything that luau-lsp needs to know.
#[derive(Debug, Clone)]
pub struct LuauLspConfig {
    pub tool: ToolEntry,
    pub settings: AnalyzeConfig,
    pub src_dirs: Vec<PathBuf>,
}

impl Default for LuauLspConfig {
    fn default() -> Self {
        Self {
            tool: ToolEntry::default(),
            settings: AnalyzeConfig::default(),
            src_dirs: ProjectConfig::default().src_dirs,
        }
    }
}

/// How to run a tool. What it does is up to the section of its command.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
pub struct ToolEntry {
    /// Turning this off makes the commands that need the tool fail. `evi check` skips
    /// it.
    pub enabled: bool,
    /// Run this program instead of the one in evi.
    pub bin: Option<PathBuf>,
    /// More arguments for the tool.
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
    /// Configured aliases from `[aliases]` and `[analyze].aliases`, with
    /// `[aliases]` taking precedence when both define the same name.
    pub fn configured_aliases(&self) -> BTreeMap<String, String> {
        crate::aliases::merge_configured(&self.aliases, &self.analyze.aliases)
    }

    pub fn luau_lsp(&self) -> LuauLspConfig {
        let mut settings = self.analyze.clone();
        settings.aliases = self.configured_aliases();
        LuauLspConfig {
            tool: self.tools.luau_lsp.clone(),
            settings,
            src_dirs: self.project.src_dirs.clone(),
        }
    }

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
        if let Some(message) = moved_assets(&raw) {
            bail!("{} is from an older evi. {message}", path.display());
        }
        let parsed: Self = toml::from_str(&raw)
            .with_context(|| format!("failed to parse config file {}", path.display()))?;
        // These go to the tools as they are, so only the tools know what is valid.
        crate::tools::stylua::parse_settings(&parsed.fmt)
            .and_then(|_| crate::tools::selene::parse_settings(&parsed.lint))
            .with_context(|| format!("failed to parse config file {}", path.display()))?;
        for (setting, instead) in removed_settings(&raw) {
            tracing::warn!(
                "{setting} in {} does nothing anymore, {instead}",
                path.display()
            );
        }
        Ok((parsed, Some(path)))
    }
}

/// Settings from older versions that the file still has, and what to do about
/// each. Without this, evi would ignore them silently.
fn removed_settings(raw: &str) -> Vec<(&'static str, &'static str)> {
    let project = toml::from_str::<toml::Table>(raw)
        .ok()
        .and_then(|config| config.get("project")?.as_table().cloned())
        .unwrap_or_default();
    [
        (
            "place_id",
            "project.place_id",
            "set studio.auto_open to the ID instead",
        ),
        (
            "universe_id",
            "project.universe_id",
            "set rbx.universe instead",
        ),
    ]
    .into_iter()
    .filter(|(key, ..)| project.contains_key(*key))
    .map(|(_, setting, instead)| (setting, instead))
    .collect()
}

/// What to write instead of the [assets] section of older versions. Without this,
/// evi would ignore it, and the game would lose its assets.
fn moved_assets(raw: &str) -> Option<String> {
    let config: toml::Table = toml::from_str(raw).ok()?;
    let mut assets = config.get("assets")?.as_table()?.clone();
    let rbx = config.get("rbx").and_then(toml::Value::as_table);
    if rbx.is_some_and(|rbx| rbx.contains_key("assets")) {
        return Some(
            "[assets] is now [rbx.assets], which is there too, so remove [assets].".into(),
        );
    }

    let mut old_modules = Vec::new();
    let mut take_output = |table: &mut toml::Table| {
        if let Some(toml::Value::String(output)) = table.remove("output") {
            old_modules.push(output);
        }
    };
    match assets.get_mut("inputs") {
        Some(toml::Value::Table(inputs)) if !inputs.is_empty() => {
            let inputs = inputs.iter_mut().map(|(_, input)| input);
            inputs
                .filter_map(toml::Value::as_table_mut)
                .for_each(take_output);
            // It wasn't used next to these.
            assets.remove("output");
        }
        _ => take_output(&mut assets),
    }
    if old_modules.is_empty() {
        old_modules.push("src/shared/assets.luau".to_string());
    }

    // What has to go under [rbx] itself.
    let mut settings = toml::Table::new();
    let output = rbx.and_then(|rbx| rbx.get("output")?.as_str());
    let module = match output {
        Some(output) => output.to_string(),
        None => match old_modules[0].rsplit_once('/') {
            Some((folder, _)) => format!("{folder}/roblox.luau"),
            None => "roblox.luau".to_string(),
        },
    };
    if output.is_none() && module != DEFAULT_MODULE {
        settings.insert("output".to_string(), module.clone().into());
    }
    if let Some(typescript) = assets.remove("typescript") {
        settings.insert("typescript".to_string(), typescript);
    }

    let mut lines = String::new();
    if !settings.is_empty() {
        lines += &format!("[rbx]\n{settings}\n");
    }
    let assets = toml::Table::from_iter([("assets".to_string(), assets.into())]);
    lines += &toml::Table::from_iter([("rbx".to_string(), assets.into())]).to_string();
    let lines: String = lines
        .lines()
        .map(|line| match line {
            "" => "\n".to_string(),
            line => format!("  {line}\n"),
        })
        .collect();
    let merge = match rbx {
        Some(_) if !settings.is_empty() => {
            " with this, where the lines under [rbx] go into the one you have"
        }
        _ => " with this",
    };
    Some(format!(
        "[assets] is now [rbx.assets], and assets are in the same module as everything else on \
         Roblox. Replace [assets]{merge}:\n\n{lines}\nIn your code, use `.assets` of {module} \
         instead of {}, and delete the old file. evi.lock stays as it is, so nothing is uploaded \
         again.",
        old_modules.join(" and "),
    ))
}

pub fn render_default_toml(rojo_project: &str) -> String {
    let default_project = ProjectConfig::default().rojo_project;
    let mut out = format!("#:schema {}\n\n", crate::schema::URL);
    if Path::new(rojo_project) != default_project {
        out.push_str(&format!(
            "[project]\nrojo_project = {}\n\n",
            toml::Value::from(rojo_project)
        ));
    }
    out.push_str("[rbx.assets]\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auto_open_is_a_boolean_or_a_place() {
        let parse = |value: &str| {
            toml::from_str::<EviConfig>(&format!("[studio]\nauto_open = {value}"))
                .map(|config| config.studio.auto_open)
        };
        assert_eq!(parse("true").unwrap(), AutoOpen::Local(true));
        assert_eq!(parse("false").unwrap(), AutoOpen::Local(false));
        assert_eq!(
            parse("1234567890").unwrap(),
            AutoOpen::Place(NonZeroU64::new(1234567890).unwrap())
        );
        assert_eq!(parse("-1").unwrap(), AutoOpen::Start(MinusOne));
        // game.PlaceId is 0 in a place that isn't on Roblox.
        for wrong in ["0", "-2", "\"local\"", "\"1234567890\""] {
            let error = parse(wrong).expect_err(wrong).to_string();
            assert!(error.contains("the ID of a place on Roblox"), "{error}");
        }
    }

    #[test]
    fn removed_settings_are_not_ignored_silently() {
        let settings = |raw| -> Vec<_> {
            let found = removed_settings(raw).into_iter();
            found.map(|(setting, _)| setting).collect()
        };
        assert_eq!(
            settings("[project]\nplace_id = 1\nuniverse_id = 2"),
            ["project.place_id", "project.universe_id"]
        );
        assert!(settings("[rbx]\nuniverse = 2\n[project]\nplace_file = \"a.rbxl\"").is_empty());
    }

    #[test]
    fn default_template_parses() {
        let template = render_default_toml("default.project.json");
        assert!(!template.contains("default.project.json"), "{template}");
        assert!(!template.contains("[bridge]"), "{template}");
        assert!(!template.contains("path = "), "{template}");
        let parsed: EviConfig = toml::from_str(&template).expect("default template should parse");
        assert_eq!(
            parsed.project.rojo_project,
            Path::new("default.project.json")
        );
        assert_eq!(parsed.bridge.listen_port, 34872);
        assert_eq!(parsed.bridge.upstream_port, 34873);
        assert!(parsed.tools.rojo.enabled);
        assert!(parsed.rustudio.bin.is_none());
        assert!(parsed.rustudio.args.is_empty());
        assert_eq!(parsed.rbx.module(), Some(Path::new(DEFAULT_MODULE)));
        let assets = parsed.rbx.assets.expect("assets are on by default");
        assert_eq!(assets.path, AssetsConfig::default().path);
        assert!(parsed.rbx.creator.is_none());
        assert!(parsed.test.jest.is_none());
        assert_eq!(parsed.test.jest_path, ["ReplicatedStorage", "Jest"]);
        assert_eq!(parsed.test.timeout, 60.0);
        assert_eq!(parsed.test.script_timeout, 30.0);
        assert_eq!(
            parsed.test.coverage.reporters,
            [CoverageReporter::Text, CoverageReporter::Lcov]
        );

        let custom = render_default_toml("game.project.json");
        let parsed: EviConfig = toml::from_str(&custom).expect("custom template should parse");
        assert_eq!(parsed.project.rojo_project, Path::new("game.project.json"));
    }

    #[test]
    fn test_section_parses() {
        let parsed: EviConfig = toml::from_str(
            "[test]\njest = \"bundled\"\njest_path = [\"ServerStorage\", \"Testing\", \"Jest\"]\n\n\
             [test.coverage]\nreporters = [\"json-summary\"]\n\n\
             [test.coverage.threshold]\nbranches = 70\nlines = 82.5\n",
        )
        .expect("parse");
        assert_eq!(parsed.test.jest.as_deref(), Some("bundled"));
        assert_eq!(parsed.test.jest_path, ["ServerStorage", "Testing", "Jest"]);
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
        let parsed: EviConfig = toml::from_str("").expect("parse");
        assert!(parsed.rbx.assets.is_none());
        assert!(parsed.rbx.module().is_none());

        let parsed: EviConfig = toml::from_str(
            "[rbx]\ncreator = { type = \"group\", id = 7 }\noutput = \"src/ids.luau\"\n\n\
             [rbx.assets.inputs.ui]\npath = \"icons\"\n",
        )
        .expect("parse");
        assert_eq!(parsed.rbx.module(), Some(Path::new("src/ids.luau")));
        let inputs = parsed.rbx.assets.expect("assets").inputs();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0].0.as_deref(), Some("ui"));
        assert_eq!(inputs[0].1.path, "icons");
        let creator = parsed.rbx.creator.expect("creator");
        assert_eq!(creator.to_string(), "group:7");
    }

    /// The message has to be right for whoever pastes it.
    #[test]
    fn old_assets_come_with_their_replacement() {
        let moved = |raw: &str| {
            let message = moved_assets(raw).expect("a message");
            let lines: Vec<_> = message
                .lines()
                .filter_map(|line| line.strip_prefix("  "))
                .collect();
            let config: EviConfig = toml::from_str(&lines.join("\n")).expect("valid lines");
            assert!(moved_assets(&lines.join("\n")).is_none());
            (message, config.rbx)
        };

        let (message, rbx) = moved("[assets]\n");
        assert_eq!(rbx.module(), Some(Path::new(DEFAULT_MODULE)));
        assert!(rbx.output.is_none(), "{message}");
        assert!(message.contains("instead of src/shared/assets.luau"));

        let (message, rbx) = moved(
            "[assets]\npath = \"art\"\noutput = \"src/gen/assets.luau\"\nextensions = true\n\
             typescript = true\nexisting = { \"a.png\" = 1 }\n\n[rbx]\nuniverse = 5\n",
        );
        assert_eq!(
            rbx.output.as_deref(),
            Some(Path::new("src/gen/roblox.luau"))
        );
        assert!(rbx.typescript);
        assert!(message.contains("go into the one you have"), "{message}");
        let assets = rbx.assets.expect("assets");
        assert_eq!(assets.path, "art");
        assert!(assets.extensions);
        assert_eq!(assets.existing["a.png"], 1);

        let (message, rbx) = moved(
            "[rbx]\noutput = \"src/shop.luau\"\n[assets.inputs.ui]\npath = \"ui\"\n\
             output = \"src/ui.luau\"\n[assets.inputs.sfx]\npath = \"sfx\"\n\
             output = \"src/sfx.luau\"\nbleed = false\n",
        );
        assert!(rbx.output.is_none(), "it is there already: {message}");
        assert!(
            message.contains("src/shop.luau instead of src/sfx.luau and src/ui.luau"),
            "{message}"
        );
        assert_eq!(rbx.assets.expect("assets").inputs["sfx"].bleed, Some(false));

        assert!(moved_assets("[assets]\n[rbx.assets]\n").is_some());
        assert!(moved_assets("[rbx.assets]\npath = \"art\"\n").is_none());
    }

    #[test]
    fn an_environment_replaces_only_what_it_has() {
        let parsed: EviConfig = toml::from_str(
            "[rbx]\nuniverse = 1\ncreator = { type = \"group\", id = 7 }\n\n\
             [rbx.products.coins]\nname = \"Coins\"\nprice = 50\nid = 11\n\n\
             [rbx.game]\nname = \"Mine\"\nprivate_server_cost = \"disabled\"\n\n\
             [rbx.environments.dev]\nuniverse = 2\nproducts.coins.price = 1\n\
             name_prefix = \"[dev] \"\ngame.private_server_cost = 0\n\n\
             [rbx.environments.live]\nuniverse = 1\n\n\
             [rbx.environments.typo]\nuniverse = 3\nproduct = 1\n\n\
             [rbx.environments.art]\nuniverse = 4\nassets.path = \"dev\"\n\n\
             [rbx.environments.empty]\n\n\
             [rbx.assets]\npath = \"art\"\n",
        )
        .expect("parse");
        let rbx = &parsed.rbx;

        assert_eq!(
            rbx.environment(None).unwrap().products["coins"].id,
            Some(11)
        );
        let dev = rbx.environment(Some("dev")).expect("dev");
        assert_eq!(dev.universe, Some(2));
        assert_eq!(dev.creator, rbx.creator);
        assert_eq!(dev.assets.expect("assets").path, "art");
        assert_eq!(dev.products["coins"].name, "Coins");
        assert_eq!(dev.products["coins"].price, 1);
        assert_eq!(dev.products["coins"].id, None, "the ID is another game's");

        let game = dev.game.expect("game");
        assert_eq!(game.name.as_deref(), Some("[dev] Mine"));
        assert_eq!(game.private_server_cost, Some(PrivateServerCost::Robux(0)));

        for name in ["live", "typo", "art", "empty", "missing"] {
            assert!(rbx.environment(Some(name)).is_err(), "{name}");
        }
    }

    #[test]
    fn rustudio_section_is_optional() {
        let parsed: EviConfig = toml::from_str("").expect("parse");
        assert!(parsed.rustudio.bin.is_none());

        let parsed: EviConfig =
            toml::from_str("[rustudio]\nbin = \"/opt/rustudio/rustudio\"\n").expect("parse");
        assert_eq!(
            parsed.rustudio.bin.as_deref(),
            Some(Path::new("/opt/rustudio/rustudio"))
        );
    }

    #[test]
    fn analyze_defaults_and_typed_options() {
        let parsed: EviConfig = toml::from_str("").expect("parse");
        assert!(parsed.tools.luau_lsp.enabled);
        let settings = parsed.analyze;
        assert_eq!(settings.solver, LuauSolver::New);
        assert!(settings.ignore.is_empty());
        assert!(settings.base_luaurc.is_none());
        assert!(settings.fflags.is_empty());
        assert_eq!(settings.language_mode, LanguageMode::Strict);

        let parsed: EviConfig = toml::from_str(
            r#"
[analyze]
solver = "old"
ignore = ["**/Generated/**"]
base_luaurc = "custom.luaurc"
fflags = { LuauFlagA = true, LuauFlagB = 42, LuauFlagC = "custom" }
"#,
        )
        .expect("parse");
        let settings = parsed.analyze;
        assert_eq!(settings.solver, LuauSolver::Old);
        assert_eq!(settings.ignore, ["**/Generated/**"]);
        assert_eq!(
            settings.base_luaurc.as_deref(),
            Some(Path::new("custom.luaurc"))
        );
        assert_eq!(settings.fflags["LuauFlagA"].as_flag_string(), "true");
        assert_eq!(settings.fflags["LuauFlagB"].as_flag_string(), "42");
        assert_eq!(settings.fflags["LuauFlagC"].as_flag_string(), "custom");
    }

    /// `solver` was in there once. Leaving it out silently would change results.
    #[test]
    fn tools_reject_settings_of_their_commands() {
        for (tool, setting) in [
            ("luau_lsp", "solver = \"old\""),
            ("stylua", "column_width = 80"),
        ] {
            let err = toml::from_str::<EviConfig>(&format!("[tools.{tool}]\n{setting}\n"))
                .expect_err("unknown setting");
            assert!(err.to_string().contains("unknown field"), "{err}");
        }
    }
}
