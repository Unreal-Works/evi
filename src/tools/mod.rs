mod formatted;
pub mod git_packages;
pub mod luau_lsp;
pub mod package_types;
pub mod rojo;
pub mod selene;
pub mod stylua;
pub mod wally;

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

use anyhow::{Context, Result, bail};

use crate::cli::ToolName;
use crate::config::{DEFAULT_CONFIG_FILE, EviConfig, ToolEntry, ToolsConfig};

/// Returned when a tool already reported its own output and only needs to
/// propagate a non-zero exit status.
#[derive(Debug)]
pub struct ToolExitError {
    pub tool: &'static str,
    pub code: i32,
}

impl ToolExitError {
    pub fn exit_code(&self) -> ExitCode {
        ExitCode::from(self.code.clamp(1, 255) as u8)
    }
}

impl fmt::Display for ToolExitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "tool '{}' exited with status {}", self.tool, self.code)
    }
}

impl std::error::Error for ToolExitError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolKind {
    Rojo,
    Selene,
    Wally,
    LuauLsp,
    Stylua,
}

impl ToolKind {
    pub fn from_cli(name: ToolName) -> Self {
        match name {
            ToolName::Rojo => ToolKind::Rojo,
            ToolName::Selene => ToolKind::Selene,
            ToolName::Wally => ToolKind::Wally,
            ToolName::LuauLsp => ToolKind::LuauLsp,
            ToolName::Stylua => ToolKind::Stylua,
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            ToolKind::Rojo => "rojo",
            ToolKind::Selene => "selene",
            ToolKind::Wally => "wally",
            ToolKind::LuauLsp => "luau-lsp",
            ToolKind::Stylua => "stylua",
        }
    }

    pub fn entry(self, tools: &ToolsConfig) -> &ToolEntry {
        match self {
            ToolKind::Rojo => &tools.rojo,
            ToolKind::Selene => &tools.selene,
            ToolKind::Wally => &tools.wally,
            ToolKind::LuauLsp => &tools.luau_lsp,
            ToolKind::Stylua => &tools.stylua,
        }
    }
}

/// The settings that apply to a source file: the closest of a tool's own files,
/// which go by `names`, and evi.toml. In one folder, the tool's own file wins.
fn closest_settings(file: &Path, names: &[&str]) -> Option<PathBuf> {
    file.ancestors().skip(1).find_map(|dir| {
        names
            .iter()
            .chain([&DEFAULT_CONFIG_FILE])
            .map(|name| dir.join(name))
            .find(|path| path.is_file())
    })
}

fn is_evi_toml(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name == DEFAULT_CONFIG_FILE)
}

/// The tool's own settings file in the working directory, if it has one.
fn own_settings(names: &[&str]) -> Option<PathBuf> {
    names.iter().map(PathBuf::from).find(|path| path.exists())
}

/// Say so when evi.toml has settings that the tool's own file keeps from applying.
fn warn_about_unused_settings(section: &str, settings: &toml::Table, names: &[&str]) {
    if settings.is_empty() {
        return;
    }
    if let Some(path) = own_settings(names) {
        tracing::warn!(
            "{} is used instead of [{section}] in evi.toml, keep only one of them",
            path.display()
        );
    }
}

/// Ensure a tool is enabled in evi.toml and run its configured override binary
/// when one is specified. Returns Ok(true) if an override ran and handled the call.
pub fn run_override_if_configured(
    kind: ToolKind,
    entry: &ToolEntry,
    args: &[String],
) -> Result<bool> {
    if !entry.enabled {
        bail!("tool '{}' is disabled in evi.toml", kind.display_name());
    }

    let Some(bin) = &entry.bin else {
        return Ok(false);
    };

    if !bin.exists() {
        tracing::warn!(
            tool = kind.display_name(),
            path = %bin.display(),
            "configured override binary does not exist, falling back to built-in tool"
        );
        return Ok(false);
    }

    tracing::debug!(tool = kind.display_name(), path = %bin.display(), ?args, "running override binary");
    let status = Command::new(bin)
        .args(&entry.args)
        .args(args)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status()
        .with_context(|| format!("failed to execute {}", bin.display()))?;
    if !status.success() {
        return Err(ToolExitError {
            tool: kind.display_name(),
            code: status.code().unwrap_or(1),
        }
        .into());
    }
    Ok(true)
}

/// Dispatch a tool invocation directly to the built-in library, or run an
/// explicit override binary if configured in evi.toml.
pub async fn run_tool(kind: ToolKind, config: &EviConfig, args: &[String]) -> Result<()> {
    let entry = kind.entry(&config.tools);
    if run_override_if_configured(kind, entry, args)? {
        return Ok(());
    }

    match kind {
        ToolKind::Rojo => rojo::run_raw(entry, args),
        ToolKind::Selene => selene::run_raw(entry, &config.lint, args),
        ToolKind::Wally => wally::run_raw(entry, args),
        ToolKind::LuauLsp => luau_lsp::run_raw(&config.luau_lsp(), args),
        ToolKind::Stylua => stylua::run_raw(entry, &config.fmt, args),
    }
}
