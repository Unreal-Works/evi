use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use walkdir::WalkDir;

use crate::config::{AnalyzeConfig, LuauLspConfig, ProjectConfig, ToolEntry};
use crate::tools::luau_lsp::{resolved_fflags, resolved_ignores};

const IGNORED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    "build",
    "out",
    ".cache",
    "_Index",
    "Packages",
    "ServerPackages",
    "DevPackages",
];

#[derive(Debug, Clone)]
pub struct DiscoveredProject {
    pub root: PathBuf,
    pub name: String,
    pub root_uri: String,
    pub project_file: PathBuf,
    /// The project's own sourcemap, relative to its root.
    pub sourcemap_file_name: String,
    /// Normalized FFlag args from the project's `[analyze]` settings.
    pub luau_lsp_flags: Vec<String>,
    /// Ignore globs from the project's `[analyze]` settings and defaults.
    pub luau_lsp_ignore: Vec<String>,
    /// The project's `[analyze]` settings.
    pub luau_lsp: LuauLspConfig,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MinimalEviConfig {
    project: MinimalProjectConfig,
    aliases: BTreeMap<String, String>,
    analyze: AnalyzeConfig,
    tools: MinimalToolsConfig,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MinimalToolsConfig {
    luau_lsp: ToolEntry,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct MinimalProjectConfig {
    rojo_project: Option<PathBuf>,
    sourcemap_path: Option<PathBuf>,
    src_dirs: Option<Vec<PathBuf>>,
}

/// Discover all Roblox/Rojo project roots inside the given workspace folders.
/// Once a directory is identified as a project root, we do not descend into it
/// for nested project files (such as test places inside a plugin repository).
pub fn discover_projects(workspace_roots: &[PathBuf]) -> Vec<DiscoveredProject> {
    let mut projects = Vec::new();
    let mut seen_roots = HashSet::new();

    for workspace_root in workspace_roots {
        if !workspace_root.is_dir() {
            continue;
        }

        let mut it = WalkDir::new(workspace_root).follow_links(false).into_iter();
        while let Some(entry) = it.next() {
            let Ok(entry) = entry else {
                continue;
            };
            if !entry.file_type().is_dir() {
                continue;
            }

            let dir = entry.path();
            if dir != workspace_root && should_ignore_dir(dir) {
                it.skip_current_dir();
                continue;
            }

            if let Some(project) = detect_project_in_dir(dir) {
                let canonical =
                    fs::canonicalize(&project.root).unwrap_or_else(|_| project.root.clone());
                if seen_roots.insert(canonical) {
                    projects.push(project);
                }
                it.skip_current_dir();
            }
        }
    }

    projects.sort_by(|a, b| a.root.cmp(&b.root));
    projects
}

/// Whether the evi.toml in `dir` has a mistake, so that its settings can't be used.
pub fn has_broken_settings(dir: &Path) -> bool {
    fs::read_to_string(dir.join(crate::config::DEFAULT_CONFIG_FILE))
        .is_ok_and(|raw| toml::from_str::<MinimalEviConfig>(&raw).is_err())
}

fn should_ignore_dir(dir: &Path) -> bool {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    IGNORED_DIRS.contains(&name)
}

fn detect_project_in_dir(dir: &Path) -> Option<DiscoveredProject> {
    let evi_toml = dir.join("evi.toml");
    if evi_toml.is_file() {
        if let Ok(raw) = fs::read_to_string(&evi_toml) {
            match toml::from_str::<MinimalEviConfig>(&raw) {
                Ok(parsed) => {
                    let rel_project = parsed
                        .project
                        .rojo_project
                        .unwrap_or_else(|| PathBuf::from("default.project.json"));
                    let rel_sourcemap = parsed
                        .project
                        .sourcemap_path
                        .unwrap_or_else(|| PathBuf::from("sourcemap.json"));
                    let project_file = dir.join(&rel_project);
                    if project_file.is_file() {
                        let mut project = build_project(dir, project_file, rel_sourcemap);
                        let mut settings = parsed.analyze;
                        settings.aliases =
                            crate::aliases::merge_configured(&parsed.aliases, &settings.aliases);
                        let luau_lsp = LuauLspConfig {
                            tool: parsed.tools.luau_lsp,
                            settings,
                            src_dirs: parsed
                                .project
                                .src_dirs
                                .unwrap_or_else(|| ProjectConfig::default().src_dirs),
                        };
                        project.luau_lsp_flags = resolved_fflags(&luau_lsp);
                        project.luau_lsp_ignore = resolved_ignores(&luau_lsp.settings);
                        project.luau_lsp = luau_lsp;
                        return Some(project);
                    }
                }
                Err(err) => tracing::warn!(
                    "using the default settings for {}, its evi.toml has a mistake: {err}",
                    dir.display()
                ),
            }
        }
    }

    let chosen = pick_project_json(dir)?;
    Some(build_project(dir, chosen, PathBuf::from("sourcemap.json")))
}

fn pick_project_json(dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(dir).ok()?;
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.ends_with(".project.json") {
            candidates.push((name.to_string(), path));
        }
    }

    if candidates.is_empty() {
        return None;
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    for preferred in ["default.project.json", "plugin.project.json"] {
        if let Some((_, path)) = candidates.iter().find(|(name, _)| name == preferred) {
            return Some(path.clone());
        }
    }

    if let Some((_, path)) = candidates
        .iter()
        .find(|(name, _)| !name.to_ascii_lowercase().contains("test"))
    {
        return Some(path.clone());
    }

    Some(candidates[0].1.clone())
}

fn build_project(dir: &Path, project_file: PathBuf, rel_sourcemap: PathBuf) -> DiscoveredProject {
    // On Windows, the canonical path starts with `\\?\`, unlike the one that the editor has.
    let root = if cfg!(windows) {
        std::path::absolute(dir)
    } else {
        fs::canonicalize(dir)
    }
    .unwrap_or_else(|_| dir.to_path_buf());
    let name = root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project")
        .to_string();
    let root_uri = path_to_file_uri(&root);
    let sourcemap_file_name = rel_sourcemap.to_string_lossy().replace('\\', "/");

    let default_luau = LuauLspConfig::default();
    DiscoveredProject {
        root,
        name,
        root_uri,
        project_file,
        sourcemap_file_name,
        luau_lsp_flags: resolved_fflags(&default_luau),
        luau_lsp_ignore: resolved_ignores(&default_luau.settings),
        luau_lsp: default_luau,
    }
}

/// Write a file URI the way that `path_to_file_uri` does, because editors and
/// luau-lsp encode them differently: `file:///d%3A/game` is `file:///D:/game`.
pub fn normalize_uri(uri: &str) -> String {
    match file_uri_to_path(uri) {
        Some(path) => path_to_file_uri(&path),
        None => trim_uri(uri),
    }
}

/// Remove trailing slashes (except for the bare root) so prefix matching aligns
/// with luau-lsp's WorkspaceFolder lookup.
fn trim_uri(uri: &str) -> String {
    let trimmed = uri.trim_end_matches('/');
    if trimmed == "file:" {
        "file:///".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Convert a file:// URI into a local filesystem PathBuf.
pub fn file_uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let path_str = if let Some(after_localhost) = rest.strip_prefix("localhost/") {
        format!("/{after_localhost}")
    } else {
        rest.to_string()
    };

    let decoded = percent_decode(&path_str)?;

    #[cfg(windows)]
    {
        let stripped = decoded.strip_prefix('/').unwrap_or(&decoded);
        Some(PathBuf::from(stripped))
    }

    #[cfg(not(windows))]
    {
        Some(PathBuf::from(decoded))
    }
}

/// Convert a local filesystem path into a normalized file:// URI.
pub fn path_to_file_uri(path: &Path) -> String {
    let mut raw = path.to_string_lossy().replace('\\', "/");
    if cfg!(windows) && raw.as_bytes().get(1) == Some(&b':') {
        raw[..1].make_ascii_lowercase();
    }
    let with_leading_slash = if raw.starts_with('/') {
        raw
    } else {
        format!("/{raw}")
    };
    let encoded = percent_encode_path(&with_leading_slash);
    trim_uri(&format!("file://{encoded}"))
}

fn percent_decode(input: &str) -> Option<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = hex_val(bytes[i + 1])?;
            let lo = hex_val(bytes[i + 2])?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_encode_path(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(byte as char)
            }
            _ => {
                out.push('%');
                out.push(hex_upper(byte >> 4));
                out.push(hex_upper(byte & 0x0f));
            }
        }
    }
    out
}

fn hex_upper(n: u8) -> char {
    match n {
        0..=9 => (b'0' + n) as char,
        10..=15 => (b'A' + (n - 10)) as char,
        _ => unreachable!(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uri_round_trip() {
        let path = PathBuf::from("/home/user/my project/examples/demo");
        let uri = path_to_file_uri(&path);
        assert_eq!(uri, "file:///home/user/my%20project/examples/demo");
        assert_eq!(file_uri_to_path(&uri), Some(path));
        assert_eq!(
            normalize_uri("file:///home/%75ser/my%20project/examples/demo/"),
            uri
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_drive_can_be_written_in_several_ways() {
        let game = path_to_file_uri(Path::new("D:\\my game"));
        assert_eq!(game, "file:///d:/my%20game");
        for uri in ["file:///d%3A/my%20game", "file:///D:/my%20game/"] {
            assert_eq!(normalize_uri(uri), game);
        }
        assert!(Path::new("d:/game/src").starts_with("D:\\game"));
    }

    #[test]
    fn discovers_demo_and_rojo_without_nested_test_place() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let projects = discover_projects(&[repo_root]);
        let names: Vec<&str> = projects.iter().map(|p| p.name.as_str()).collect();
        assert!(names.contains(&"demo"), "expected demo in {names:?}");
        let demo = projects.iter().find(|p| p.name == "demo").unwrap();
        assert!(
            demo.luau_lsp_flags
                .contains(&"--flag:LuauSolverV2=true".to_string()),
            "expected demo evi.toml flags, got {:?}",
            demo.luau_lsp_flags
        );
        assert!(
            !demo
                .luau_lsp_flags
                .iter()
                .any(|a| a.starts_with("--ignore")),
            "analyze-only args must not leak into lsp flags"
        );
        assert!(names.contains(&"rojo"), "expected rojo in {names:?}");
        assert!(
            !projects
                .iter()
                .any(|p| p.project_file.ends_with("test-place.project.json")),
            "should not treat nested test-place.project.json as a separate workspace"
        );
    }
}
