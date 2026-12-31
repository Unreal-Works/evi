use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use full_moon::LuaVersion;
use globset::{Glob, GlobSet, GlobSetBuilder};
pub use selene_lib::lints::Severity;
use selene_lib::standard_library::StandardLibrary;
use selene_lib::{Checker, CheckerConfig};
use walkdir::WalkDir;

use crate::config::{StyleSections, ToolEntry};
use crate::diagnostics::{
    self, Diagnostic, FileId, Label, Reporter, Severity as DiagnosticSeverity, Summary,
};
use crate::{parallel, tools};

const CONFIG_FILES: &[&str] = &["selene.toml"];

const EMBEDDED_LUA51_STD: &str = r#"
lua_versions: [lua51]
globals:
  _G: { any: true }
  _VERSION: { property: read-only }
  assert: { any: true }
  collectgarbage: { any: true }
  coroutine: { any: true }
  debug: { any: true }
  dofile: { any: true }
  error: { any: true }
  getfenv: { any: true }
  getmetatable: { any: true }
  io: { any: true }
  ipairs: { any: true }
  load: { any: true }
  loadfile: { any: true }
  loadstring: { any: true }
  math: { any: true }
  module: { any: true }
  next: { any: true }
  os: { any: true }
  package: { any: true }
  pairs: { any: true }
  pcall: { any: true }
  print: { any: true }
  rawequal: { any: true }
  rawget: { any: true }
  rawlen: { any: true }
  rawset: { any: true }
  require: { any: true }
  select: { any: true }
  setfenv: { any: true }
  setmetatable: { any: true }
  string: { any: true }
  table: { any: true }
  tonumber: { any: true }
  tostring: { any: true }
  type: { any: true }
  unpack: { any: true }
  xpcall: { any: true }
"#;

const EMBEDDED_ROBLOX_STD: &str = r#"
lua_versions: [luau]
globals:
  _G: { any: true }
  _VERSION: { property: read-only }
  assert: { any: true }
  bit32: { any: true }
  buffer: { any: true }
  collectgarbage: { any: true }
  coroutine: { any: true }
  debug: { any: true }
  delay: { any: true }
  elapsedTime: { any: true }
  error: { any: true }
  gcinfo: { any: true }
  getfenv: { any: true }
  getmetatable: { any: true }
  ipairs: { any: true }
  loadstring: { any: true }
  math: { any: true }
  newproxy: { any: true }
  next: { any: true }
  os: { any: true }
  pairs: { any: true }
  pcall: { any: true }
  print: { any: true }
  rawequal: { any: true }
  rawget: { any: true }
  rawlen: { any: true }
  rawset: { any: true }
  require: { any: true }
  select: { any: true }
  setfenv: { any: true }
  setmetatable: { any: true }
  shared: { any: true }
  spawn: { any: true }
  string: { any: true }
  table: { any: true }
  task: { any: true }
  tick: { any: true }
  time: { any: true }
  tonumber: { any: true }
  tostring: { any: true }
  type: { any: true }
  typeof: { any: true }
  unpack: { any: true }
  utf8: { any: true }
  vector: { any: true }
  version: { any: true }
  wait: { any: true }
  warn: { any: true }
  xpcall: { any: true }
  game: { any: true }
  workspace: { any: true }
  script: { any: true }
  plugin: { any: true }
  settings: { any: true }
  UserSettings: { any: true }
  Enum: { any: true }
  Instance: { any: true }
  Axes: { any: true }
  BrickColor: { any: true }
  CatalogSearchParams: { any: true }
  CFrame: { any: true }
  Color3: { any: true }
  ColorSequence: { any: true }
  ColorSequenceKeypoint: { any: true }
  DateTime: { any: true }
  DockWidgetPluginGuiInfo: { any: true }
  Faces: { any: true }
  FloatCurveKey: { any: true }
  Font: { any: true }
  NumberRange: { any: true }
  NumberSequence: { any: true }
  NumberSequenceKeypoint: { any: true }
  OverlapParams: { any: true }
  Path2DControlPoint: { any: true }
  PathWaypoint: { any: true }
  PhysicalProperties: { any: true }
  Random: { any: true }
  Ray: { any: true }
  RaycastParams: { any: true }
  Rect: { any: true }
  Region3: { any: true }
  Region3int16: { any: true }
  RotationCurveKey: { any: true }
  SharedTable: { any: true }
  TweenInfo: { any: true }
  UDim: { any: true }
  UDim2: { any: true }
  Vector2: { any: true }
  Vector2int16: { any: true }
  Vector3: { any: true }
  Vector3int16: { any: true }
"#;

pub fn lint_with_summaries(
    entry: &ToolEntry,
    settings: &toml::Table,
    src_dirs: &[PathBuf],
    extra_args: &[String],
    label: &'static str,
    summaries: Option<&mut Vec<Summary>>,
) -> Result<()> {
    let mut paths = Vec::new();
    let mut config_path: Option<PathBuf> = None;

    let mut iter = entry.args.iter().chain(extra_args.iter());
    while let Some(arg) = iter.next() {
        if arg == "--config" {
            if let Some(value) = iter.next() {
                config_path = Some(PathBuf::from(value));
            }
            continue;
        }
        if arg.starts_with('-') {
            continue;
        }
        paths.push(PathBuf::from(arg));
    }

    if paths.is_empty() {
        paths.extend(src_dirs.iter().cloned());
    }

    if config_path.is_none() {
        tools::warn_about_unused_settings("lint", settings, CONFIG_FILES);
    }
    let (config, config_dir) = load_config(settings, config_path.as_deref())?;
    let exclude = build_exclude_set(&config.exclude)?;
    let std_lib = load_standard_library(config.std.as_deref(), &config_dir)?;
    let checker = Checker::new(config, std_lib)
        .map_err(|err| anyhow::anyhow!("failed to initialize checker: {err}"))?;

    let files: Vec<PathBuf> = paths
        .iter()
        .flat_map(|target| collect_lua_files(target))
        .filter(|path| !exclude.is_match(path))
        .collect();

    // Linting is nearly all of the work. Reporting stays in order.
    let results = parallel::map(&files, |file_path| {
        let source = fs::read_to_string(file_path)?;
        let found = full_moon::parse_fallible(&source, LuaVersion::luau())
            .into_result()
            .map(|ast| checker.test_on(&ast));
        io::Result::Ok((source, found))
    });

    let mut reporter = Reporter::stderr();
    for (file_path, result) in files.iter().zip(results) {
        let (source, found) = match result {
            Ok(result) => result,
            Err(err) => {
                tracing::warn!(path = %file_path.display(), %err, "failed to read file for selene");
                continue;
            }
        };
        let file_id = reporter.add_file(file_path, source);
        match found {
            Ok(items) => {
                for item in items {
                    let severity = match item.severity {
                        Severity::Allow => continue,
                        Severity::Error => DiagnosticSeverity::Error,
                        Severity::Warning => DiagnosticSeverity::Warning,
                    };
                    reporter.emit(&to_diagnostic(file_id, severity, item.diagnostic));
                }
            }
            Err(errors) => {
                for err in &errors {
                    reporter.emit(&diagnostics::parse_error(file_id, err));
                }
            }
        }
    }

    reporter.finish_with(label, Some(files.len()), summaries)
}

fn to_diagnostic(
    file_id: FileId,
    severity: DiagnosticSeverity,
    diagnostic: selene_lib::lints::Diagnostic,
) -> Diagnostic<FileId> {
    let label = |label: selene_lib::lints::Label, primary: bool| {
        let range = label.range.0 as usize..label.range.1 as usize;
        let built = if primary {
            Label::primary(file_id, range)
        } else {
            Label::secondary(file_id, range)
        };
        match label.message {
            Some(msg) => built.with_message(msg),
            None => built,
        }
    };

    let mut labels = Vec::with_capacity(1 + diagnostic.secondary_labels.len());
    labels.push(label(diagnostic.primary_label, true));
    labels.extend(
        diagnostic
            .secondary_labels
            .into_iter()
            .map(|l| label(l, false)),
    );

    Diagnostic::new(severity)
        .with_code(diagnostic.code)
        .with_message(diagnostic.message)
        .with_labels(labels)
        .with_notes(diagnostic.notes)
}

pub fn run_raw(entry: &ToolEntry, settings: &toml::Table, extra_args: &[String]) -> Result<()> {
    lint_with_summaries(entry, settings, &[], extra_args, "selene", None)
}

#[derive(Debug, Clone)]
pub struct SeleneDiagnostic {
    pub start_byte: usize,
    pub end_byte: usize,
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub notes: Vec<String>,
}

struct CachedChecker {
    mtime: Option<SystemTime>,
    config_dir: PathBuf,
    exclude: GlobSet,
    checker: Checker<toml::Value>,
}

/// Reusable selene runner that resolves the nearest selene.toml or evi.toml
/// for each file and caches compiled checkers with mtime-based reloading.
#[derive(Default)]
pub struct SeleneRunner {
    cache: HashMap<Option<PathBuf>, CachedChecker>,
}

impl SeleneRunner {
    pub fn lint_text(&mut self, file_path: &Path, source: &str) -> Result<Vec<SeleneDiagnostic>> {
        let config_path = tools::closest_settings(file_path, CONFIG_FILES);
        let mtime = config_path
            .as_deref()
            .and_then(|p| fs::metadata(p).ok())
            .and_then(|m| m.modified().ok());

        let needs_reload = match self.cache.get(&config_path) {
            Some(entry) => entry.mtime != mtime,
            None => true,
        };

        if needs_reload {
            let (config, config_dir) = match &config_path {
                Some(path) => parse_config_file(path)?,
                None => (parse_settings(&toml::Table::new())?, working_dir()),
            };
            let exclude = build_exclude_set(&config.exclude)?;
            let std_lib = load_standard_library(config.std.as_deref(), &config_dir)?;
            let checker = Checker::new(config, std_lib)
                .map_err(|err| anyhow::anyhow!("failed to initialize selene checker: {err}"))?;
            self.cache.insert(
                config_path.clone(),
                CachedChecker {
                    mtime,
                    config_dir,
                    exclude,
                    checker,
                },
            );
        }

        let entry = self
            .cache
            .get(&config_path)
            .expect("selene checker cache entry was just populated");

        let match_path = file_path
            .strip_prefix(&entry.config_dir)
            .unwrap_or(file_path);
        if entry.exclude.is_match(match_path) || entry.exclude.is_match(file_path) {
            return Ok(Vec::new());
        }

        // Skip syntax errors here because luau-lsp already reports them accurately.
        let Ok(ast) =
            full_moon::parse_fallible(source, full_moon::LuaVersion::luau()).into_result()
        else {
            return Ok(Vec::new());
        };

        let mut results = Vec::new();
        for item in entry.checker.test_on(&ast) {
            if item.severity == Severity::Allow {
                continue;
            }
            let primary = item.diagnostic.primary_label;
            results.push(SeleneDiagnostic {
                start_byte: primary.range.0 as usize,
                end_byte: primary.range.1 as usize,
                severity: item.severity,
                code: item.diagnostic.code.to_string(),
                message: item.diagnostic.message,
                notes: item.diagnostic.notes,
            });
        }
        Ok(results)
    }
}

/// The settings under [lint] in evi.toml.
pub fn parse_settings(settings: &toml::Table) -> Result<CheckerConfig<toml::Value>> {
    settings
        .clone()
        .try_into()
        .context("invalid settings under [lint]")
}

fn working_dir() -> PathBuf {
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

/// The settings, and the folder that their paths start from.
fn load_config(
    settings: &toml::Table,
    explicit: Option<&Path>,
) -> Result<(CheckerConfig<toml::Value>, PathBuf)> {
    let own = explicit
        .map(PathBuf::from)
        .or_else(|| tools::own_settings(CONFIG_FILES));
    match own {
        Some(path) => parse_config_file(&path),
        None => Ok((parse_settings(settings)?, working_dir())),
    }
}

fn parse_config_file(path: &Path) -> Result<(CheckerConfig<toml::Value>, PathBuf)> {
    let parsed = if tools::is_evi_toml(path) {
        parse_settings(&StyleSections::read(path)?.lint)?
    } else {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&raw).with_context(|| format!("failed to parse {}", path.display()))?
    };
    let config_dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."));
    Ok((parsed, config_dir))
}

fn load_standard_library(spec: Option<&str>, base_dir: &Path) -> Result<StandardLibrary> {
    let spec = spec.unwrap_or("roblox");
    let mut merged = StandardLibrary::default();

    for name in spec.split('+').map(str::trim).filter(|s| !s.is_empty()) {
        let local_yml = base_dir.join(format!("{name}.yml"));
        let local_yaml = base_dir.join(format!("{name}.yaml"));

        let piece: StandardLibrary = if local_yml.exists() {
            let raw = fs::read_to_string(&local_yml)?;
            serde_yaml::from_str(&raw)
                .with_context(|| format!("failed to parse {}", local_yml.display()))?
        } else if local_yaml.exists() {
            let raw = fs::read_to_string(&local_yaml)?;
            serde_yaml::from_str(&raw)
                .with_context(|| format!("failed to parse {}", local_yaml.display()))?
        } else if name == "roblox" || name == "luau" {
            serde_yaml::from_str(EMBEDDED_ROBLOX_STD)
                .context("failed to parse embedded roblox standard library")?
        } else if name == "lua51" {
            serde_yaml::from_str(EMBEDDED_LUA51_STD)
                .context("failed to parse embedded lua51 standard library")?
        } else {
            bail!(
                "unknown selene standard library '{name}' (provide {name}.yml in {})",
                base_dir.display()
            );
        };

        merged.globals.extend(piece.globals);
        merged.structs.extend(piece.structs);
        merged.roblox_classes.extend(piece.roblox_classes);
        for version in piece.lua_versions {
            if !merged.lua_versions.contains(&version) {
                merged.lua_versions.push(version);
            }
        }
    }

    Ok(merged)
}

fn build_exclude_set(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        builder
            .add(Glob::new(pattern).with_context(|| format!("invalid exclude glob '{pattern}'"))?);
    }
    builder.build().context("failed to compile exclude globs")
}

fn collect_lua_files(target: &Path) -> Vec<PathBuf> {
    if !target.exists() {
        return Vec::new();
    }
    if target.is_file() {
        return vec![target.to_path_buf()];
    }

    WalkDir::new(target)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .filter(|path| {
            matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("lua" | "luau")
            )
        })
        .collect()
}
