//! Require-by-string aliases for both Roblox and luau-lsp.
//!
//! Aliases from `evi.toml` and installed Wally packages are exposed to analysis
//! through the generated `.luaurc` and to Roblox at runtime through `.config`
//! ModuleScripts injected into the Rojo tree.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result};
use librojo::{
    AppliedPatchSet, InstanceMetadata, InstanceSnapshot, InstanceWithMeta, PatchAdd, PatchSet,
    PatchUpdate, RojoTree, TreeHook, apply_patch_set,
};
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{HashMapExt as _, UstrMap, ustr};

use crate::testing::jest::{self, GLOBALS_ALIAS};

/// Where Wally installs packages, in priority order when two realms share a name.
const PACKAGE_DIRS: [&str; 3] = ["Packages", "ServerPackages", "DevPackages"];

/// Name of the ModuleScript that Roblox reads for require-by-string aliases.
pub const CONFIG_MODULE_NAME: &str = ".config";

/// Returns whether `name` is allowed as a Luau require alias.
pub fn is_valid_alias(name: &str) -> bool {
    if name.is_empty() || name == "." || name == ".." {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Returns whether `name` is a built-in Luau or Roblox alias that auto-discovered
/// packages must not shadow.
fn is_reserved_alias(name: &str) -> bool {
    name.eq_ignore_ascii_case("self") || name.eq_ignore_ascii_case("game")
}

/// Combine `[aliases]` with `[analyze].aliases`. Entries in `primary` win
/// case-insensitively because Luau treats aliases without regard to case.
pub fn merge_configured(
    primary: &BTreeMap<String, String>,
    fallback: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let mut merged = BTreeMap::new();
    let mut seen = HashSet::new();

    for (name, value) in primary {
        if seen.insert(name.to_ascii_lowercase()) {
            merged.insert(name.clone(), value.clone());
        }
    }
    for (name, value) in fallback {
        if seen.insert(name.to_ascii_lowercase()) {
            merged.insert(name.clone(), value.clone());
        }
    }

    merged
}

/// Find direct child directories of each configured `src_dirs` entry, keyed by
/// folder name so `src/client` becomes `@client` without configuration.
pub fn discover_src_folders(
    project_root: &Path,
    src_dirs: &[PathBuf],
) -> BTreeMap<String, PathBuf> {
    let mut folders = BTreeMap::new();
    let mut seen = HashSet::new();

    for src_dir in src_dirs {
        let dir = project_root.join(src_dir);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };

        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect();
        paths.sort();

        for path in paths {
            if !path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if name.starts_with('.') || !is_valid_alias(name) || is_reserved_alias(name) {
                continue;
            }
            if seen.insert(name.to_ascii_lowercase()) {
                folders.insert(name.to_string(), path);
            }
        }
    }

    folders
}

/// Find installed Wally package link modules in `Packages`, `ServerPackages` and
/// `DevPackages`, keyed by their package name.
pub fn discover_packages(project_root: &Path) -> BTreeMap<String, PathBuf> {
    let mut packages = BTreeMap::new();
    let mut seen = HashSet::new();

    for dir_name in PACKAGE_DIRS {
        let dir = project_root.join(dir_name);
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };

        let mut paths: Vec<PathBuf> = entries
            .filter_map(|entry| entry.ok().map(|entry| entry.path()))
            .collect();
        paths.sort();

        for path in paths {
            if !path.is_file() {
                continue;
            }
            let Some(alias) = package_alias_from_file(&path) else {
                continue;
            };
            if !is_valid_alias(alias) || is_reserved_alias(alias) {
                continue;
            }
            if seen.insert(alias.to_ascii_lowercase()) {
                packages.insert(alias.to_string(), path);
            }
        }
    }

    packages
}

/// Extract the alias name from a Wally package link filename, skipping init
/// files, dotfiles, and non-ModuleScript script files.
fn package_alias_from_file(path: &Path) -> Option<&str> {
    let file_name = path.file_name()?.to_str()?;
    if file_name.starts_with('.') {
        return None;
    }
    let stem = file_name
        .strip_suffix(".luau")
        .or_else(|| file_name.strip_suffix(".lua"))?;
    if stem.eq_ignore_ascii_case("init") {
        return None;
    }
    for suffix in [".server", ".client", ".plugin"] {
        if stem.ends_with(suffix) {
            return None;
        }
    }
    Some(stem)
}

/// Resolve aliases for the generated `.luaurc` read by luau-lsp.
///
/// Configured aliases keep `@` and `~` targets as written and turn filesystem
/// paths into absolute paths. Direct folders inside `src_dirs` and installed
/// Wally packages are added underneath without overriding configured aliases. The
/// bundled Jest comes last. Its alias only exists during `evi test` in Roblox.
pub fn for_luaurc(
    configured: &BTreeMap<String, String>,
    project_root: &Path,
    src_dirs: &[PathBuf],
) -> Result<BTreeMap<String, String>> {
    let root = std::path::absolute(project_root)
        .with_context(|| format!("failed to find {}", project_root.display()))?;

    let mut aliases = BTreeMap::new();
    let mut seen = HashSet::new();

    for (name, value) in configured {
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        let resolved = if value.starts_with(['@', '~']) {
            value.clone()
        } else {
            let path = resolve_luaurc_fs_path(&root, value);
            path.display().to_string().replace('\\', "/")
        };
        aliases.insert(name.clone(), resolved);
    }

    for (name, path) in discover_src_folders(&root, src_dirs) {
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        let cleaned: PathBuf = path.components().collect();
        aliases.insert(name, cleaned.display().to_string().replace('\\', "/"));
    }

    for (name, path) in discover_packages(&root) {
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        let cleaned: PathBuf = path.components().collect();
        aliases.insert(name, cleaned.display().to_string().replace('\\', "/"));
    }

    if seen.insert(GLOBALS_ALIAS.to_ascii_lowercase()) {
        let types = jest::types_file()?;
        aliases.insert(
            GLOBALS_ALIAS.to_string(),
            types.display().to_string().replace('\\', "/"),
        );
    }

    Ok(aliases)
}

/// Turn a configured filesystem alias into an absolute path for `.luaurc`.
///
/// When the target names a single module without its extension (such as
/// `modules/Vide` for `modules/Vide.luau`), resolve to the actual file so
/// luau-lsp auto-imports can match it directly as `@Vide`.
fn resolve_luaurc_fs_path(root: &Path, value: &str) -> PathBuf {
    let raw: PathBuf = root.join(value).components().collect();
    if raw.is_dir() || has_lua_extension(&raw) {
        return raw;
    }
    for ext in [".luau", ".lua"] {
        let candidate = append_suffix(&raw, ext);
        if candidate.is_file() {
            return candidate;
        }
    }
    raw
}

fn has_lua_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext == "luau" || ext == "lua")
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut raw = path.as_os_str().to_os_string();
    raw.push(suffix);
    PathBuf::from(raw)
}

/// Whether `@name` already means something in the project.
pub fn is_taken(
    name: &str,
    configured: &BTreeMap<String, String>,
    project_root: &Path,
    src_dirs: &[PathBuf],
) -> bool {
    configured
        .keys()
        .chain(discover_src_folders(project_root, src_dirs).keys())
        .chain(discover_packages(project_root).keys())
        .any(|taken| taken.eq_ignore_ascii_case(name))
}

/// One hook after the other.
pub fn chain(first: TreeHook, second: TreeHook) -> TreeHook {
    Arc::new(move |tree| match (first(tree), second(tree)) {
        (Some(mut first), Some(second)) => {
            first.removed.extend(second.removed);
            first.added.extend(second.added);
            first.updated.extend(second.updated);
            Some(first)
        }
        (first, second) => first.or(second),
    })
}

/// Build a Rojo tree hook that keeps `.config` ModuleScripts in sync with the
/// project's configured aliases, `src_dirs` folders, and installed Wally packages.
pub fn tree_hook(
    project_root: PathBuf,
    src_dirs: Vec<PathBuf>,
    configured: BTreeMap<String, String>,
) -> TreeHook {
    Arc::new(move |tree| sync_tree(tree, &project_root, &src_dirs, &configured))
}

/// Inject, update, or remove synthetic `.config` ModuleScripts in `tree` so
/// Roblox scripts can require every configured, source-folder, and package
/// alias at runtime.
pub fn sync_tree(
    tree: &mut RojoTree,
    project_root: &Path,
    src_dirs: &[PathBuf],
    configured: &BTreeMap<String, String>,
) -> Option<AppliedPatchSet> {
    let aliases = resolve_datamodel_aliases(tree, project_root, src_dirs, configured);
    let targets = if aliases.is_empty() {
        Vec::new()
    } else {
        target_containers(tree)
    };
    let desired_by_target: HashMap<Ref, String> = targets
        .iter()
        .map(|&(id, ref segments)| {
            let rendered = render_config_module(&render_aliases_for_container(&aliases, segments));
            (id, rendered)
        })
        .collect();

    let mut patch_set = PatchSet::new();
    let mut handled_targets = HashSet::new();

    // Update or remove synthetic `.config` modules that are already in the tree.
    let existing = find_synthetic_configs(tree);
    for (id, parent_id, current_source) in existing {
        match desired_by_target.get(&parent_id) {
            Some(source) => {
                handled_targets.insert(parent_id);
                if current_source.as_deref() != Some(source.as_str()) {
                    let mut changed_properties = UstrMap::new();
                    changed_properties
                        .insert(ustr("Source"), Some(Variant::String(source.clone())));
                    patch_set.updated_instances.push(PatchUpdate {
                        id,
                        changed_name: None,
                        changed_class_name: None,
                        changed_properties,
                        changed_metadata: None,
                    });
                }
            }
            None => {
                patch_set.removed_instances.push(id);
            }
        }
    }

    // Add synthetic `.config` modules to any target container that lacks one.
    for (parent_id, _) in targets {
        if handled_targets.contains(&parent_id) {
            continue;
        }
        let Some(source) = desired_by_target.get(&parent_id) else {
            continue;
        };
        if has_child_named(tree, parent_id, CONFIG_MODULE_NAME) {
            let parent_name = tree
                .get_instance(parent_id)
                .map(|inst| inst.name().to_string())
                .unwrap_or_default();
            tracing::warn!(
                container = %parent_name,
                "skipping .config alias injection because a .config instance already exists there"
            );
            continue;
        }

        let mut properties = UstrMap::new();
        properties.insert(ustr("Source"), Variant::String(source.clone()));
        let snapshot = InstanceSnapshot::new()
            .name(CONFIG_MODULE_NAME)
            .class_name("ModuleScript")
            .properties(properties)
            .metadata(InstanceMetadata::new());

        patch_set.added_instances.push(PatchAdd {
            parent_id,
            instance: snapshot,
        });
    }

    if patch_set.removed_instances.is_empty()
        && patch_set.added_instances.is_empty()
        && patch_set.updated_instances.is_empty()
    {
        return None;
    }

    let applied = apply_patch_set(tree, patch_set);
    (!applied.is_empty()).then_some(applied)
}

/// Returns whether an instance was created by evi's alias injection rather than
/// backed by a file on disk.
fn is_synthetic_config(instance: &InstanceWithMeta) -> bool {
    instance.name() == CONFIG_MODULE_NAME
        && instance.class_name() == "ModuleScript"
        && instance.metadata().instigating_source.is_none()
        && instance.metadata().relevant_paths.is_empty()
}

fn find_synthetic_configs(tree: &RojoTree) -> Vec<(Ref, Ref, Option<String>)> {
    let mut found = Vec::new();
    let root_id = tree.get_root_id();
    let mut stack = vec![root_id];

    while let Some(id) = stack.pop() {
        let Some(inst) = tree.get_instance(id) else {
            continue;
        };
        if id != root_id && is_synthetic_config(&inst) {
            let source = match inst.properties().get(&ustr("Source")) {
                Some(Variant::String(text)) => Some(text.clone()),
                _ => None,
            };
            found.push((id, inst.parent(), source));
            continue;
        }
        for &child_id in inst.children() {
            stack.push(child_id);
        }
    }

    found
}

fn has_child_named(tree: &RojoTree, parent_id: Ref, name: &str) -> bool {
    let Some(parent) = tree.get_instance(parent_id) else {
        return false;
    };
    parent
        .children()
        .iter()
        .filter_map(|&child_id| tree.get_instance(child_id))
        .any(|child| child.name() == name)
}

/// Choose the containers in `tree` that need a `.config` ModuleScript so every
/// script in the game can resolve aliases at runtime, along with each
/// container's path from the tree root.
fn target_containers(tree: &RojoTree) -> Vec<(Ref, Vec<String>)> {
    let root_id = tree.get_root_id();
    let Some(root) = tree.get_instance(root_id) else {
        return Vec::new();
    };

    if root.class_name() != "DataModel" {
        return if contains_script(tree, root_id) {
            vec![(root_id, Vec::new())]
        } else {
            Vec::new()
        };
    }

    let mut targets = Vec::new();
    let mut starter_pack_has_scripts = false;
    let mut workspace = None;

    for &service_id in root.children() {
        let Some(service) = tree.get_instance(service_id) else {
            continue;
        };
        let service_name = service.name().to_string();
        let is_workspace = service.class_name() == "Workspace" || service_name == "Workspace";
        if is_workspace {
            workspace = Some((service_id, service_name.clone()));
        }

        if service.class_name() == "StarterPlayer" || service_name == "StarterPlayer" {
            // StarterPlayer is not cloned to players at runtime. Its children
            // StarterPlayerScripts and StarterCharacterScripts have their
            // children cloned into PlayerScripts and the Character model.
            let mut has_direct_script = false;
            for &child_id in service.children() {
                let Some(child) = tree.get_instance(child_id) else {
                    continue;
                };
                if is_script_class(child.class_name().as_str()) && !is_synthetic_config(&child) {
                    has_direct_script = true;
                } else if contains_script(tree, child_id) {
                    targets.push((
                        child_id,
                        vec![service_name.clone(), child.name().to_string()],
                    ));
                }
            }
            if has_direct_script {
                targets.push((service_id, vec![service_name]));
            }
            continue;
        }

        if contains_script(tree, service_id) {
            if service.class_name() == "StarterPack" || service_name == "StarterPack" {
                starter_pack_has_scripts = true;
            }
            targets.push((service_id, vec![service_name]));
        }
    }

    // Tools cloned from StarterPack are reparented under the Character in
    // Workspace when equipped, so Workspace also needs `.config`.
    if starter_pack_has_scripts {
        if let Some((ws_id, ws_name)) = workspace {
            if !targets.iter().any(|(id, _)| *id == ws_id) {
                targets.push((ws_id, vec![ws_name]));
            }
        }
    }

    targets
}

/// Containers whose children are cloned into a player instance at runtime
/// instead of staying under their edit-time service.
fn is_cloned_container(segments: &[String]) -> bool {
    match segments {
        [service] => matches!(service.as_str(), "StarterGui" | "StarterPack"),
        [service, child] => {
            service == "StarterPlayer"
                && matches!(
                    child.as_str(),
                    "StarterPlayerScripts" | "StarterCharacterScripts"
                )
        }
        _ => false,
    }
}

#[derive(Debug, Clone)]
enum ResolvedTarget {
    DataModel(Vec<String>),
    ModelRelative(Vec<String>),
    Verbatim(String),
}

fn render_aliases_for_container(
    aliases: &BTreeMap<String, ResolvedTarget>,
    container_segments: &[String],
) -> BTreeMap<String, String> {
    let use_relative_for_self = is_cloned_container(container_segments);
    aliases
        .iter()
        .map(|(name, target)| {
            let value = match target {
                ResolvedTarget::DataModel(segments) => {
                    if use_relative_for_self && segments.starts_with(container_segments) {
                        let rest = &segments[container_segments.len()..];
                        if rest.is_empty() {
                            ".".to_string()
                        } else {
                            format!("./{}", rest.join("/"))
                        }
                    } else {
                        format!("@game/{}", segments.join("/"))
                    }
                }
                ResolvedTarget::ModelRelative(segments) => {
                    if segments.is_empty() {
                        ".".to_string()
                    } else {
                        format!("./{}", segments.join("/"))
                    }
                }
                ResolvedTarget::Verbatim(raw) => raw.clone(),
            };
            (name.clone(), value)
        })
        .collect()
}

fn is_script_class(class_name: &str) -> bool {
    matches!(class_name, "Script" | "LocalScript" | "ModuleScript")
}

fn contains_script(tree: &RojoTree, id: Ref) -> bool {
    let mut stack = vec![id];
    while let Some(current) = stack.pop() {
        let Some(inst) = tree.get_instance(current) else {
            continue;
        };
        if is_synthetic_config(&inst) {
            continue;
        }
        if is_script_class(inst.class_name().as_str()) {
            return true;
        }
        for &child_id in inst.children() {
            stack.push(child_id);
        }
    }
    false
}

/// Map configured aliases, `src_dirs` folders, and installed Wally packages to
/// Roblox require paths using the instances currently present in `tree`.
fn resolve_datamodel_aliases(
    tree: &RojoTree,
    project_root: &Path,
    src_dirs: &[PathBuf],
    configured: &BTreeMap<String, String>,
) -> BTreeMap<String, ResolvedTarget> {
    let path_map = index_tree_paths(tree);
    let root = std::path::absolute(project_root).unwrap_or_else(|_| project_root.to_path_buf());

    let mut resolved = BTreeMap::new();
    let mut seen = HashSet::new();

    for (name, value) in configured {
        if !is_valid_alias(name) {
            tracing::warn!(alias = %name, "ignoring invalid alias name");
            continue;
        }
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }

        if value.starts_with('@') {
            resolved.insert(name.clone(), ResolvedTarget::Verbatim(value.clone()));
            continue;
        }
        if value.starts_with('~') {
            continue;
        }

        if let Some(target) = lookup_fs_target(&path_map, &root, value) {
            resolved.insert(name.clone(), target);
        } else {
            tracing::warn!(
                alias = %name,
                path = %value,
                "alias target is not in the Rojo project, so @{name} will not work in Studio"
            );
        }
    }

    for (name, folder_path) in discover_src_folders(&root, src_dirs) {
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        if let Some(target) = lookup_exact_path(&path_map, &folder_path) {
            resolved.insert(name, target);
        }
    }

    for (name, file_path) in discover_packages(&root) {
        if !seen.insert(name.to_ascii_lowercase()) {
            continue;
        }
        if let Some(target) = lookup_exact_path(&path_map, &file_path) {
            resolved.insert(name, target);
        }
    }

    resolved
}

/// Index every filesystem path in `tree` to its Roblox require target.
fn index_tree_paths(tree: &RojoTree) -> HashMap<PathBuf, ResolvedTarget> {
    let mut map = HashMap::new();
    let root_id = tree.get_root_id();
    let Some(root) = tree.get_instance(root_id) else {
        return map;
    };
    let is_datamodel = root.class_name() == "DataModel";

    fn visit(
        tree: &RojoTree,
        id: Ref,
        is_datamodel: bool,
        segments: &mut Vec<String>,
        map: &mut HashMap<PathBuf, ResolvedTarget>,
    ) {
        let Some(inst) = tree.get_instance(id) else {
            return;
        };
        if is_synthetic_config(&inst) {
            return;
        }

        if !segments.is_empty() {
            let target = if is_datamodel {
                ResolvedTarget::DataModel(segments.clone())
            } else {
                ResolvedTarget::ModelRelative(segments.clone())
            };
            for path in &inst.metadata().relevant_paths {
                if is_metadata_or_project_file(path) {
                    continue;
                }
                let key = normalize_lookup_path(path);
                map.entry(key).or_insert_with(|| target.clone());
            }
        } else if !is_datamodel {
            for path in &inst.metadata().relevant_paths {
                if is_metadata_or_project_file(path) {
                    continue;
                }
                let key = normalize_lookup_path(path);
                map.entry(key)
                    .or_insert_with(|| ResolvedTarget::ModelRelative(Vec::new()));
            }
        }

        for &child_id in inst.children() {
            if let Some(child) = tree.get_instance(child_id) {
                segments.push(child.name().to_string());
                visit(tree, child_id, is_datamodel, segments, map);
                segments.pop();
            }
        }
    }

    let mut segments = Vec::new();
    visit(tree, root_id, is_datamodel, &mut segments, &mut map);
    map
}

fn is_metadata_or_project_file(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    name.ends_with(".meta.json")
        || name.ends_with(".meta.jsonc")
        || name.ends_with(".project.json")
        || name.ends_with(".project.jsonc")
}

fn lookup_fs_target(
    path_map: &HashMap<PathBuf, ResolvedTarget>,
    root: &Path,
    value: &str,
) -> Option<ResolvedTarget> {
    let raw = root.join(value);
    if let Some(found) = lookup_exact_path(path_map, &raw) {
        return Some(found);
    }

    if !has_lua_extension(&raw) {
        for ext in [".luau", ".lua"] {
            let candidate = append_suffix(&raw, ext);
            if let Some(found) = lookup_exact_path(path_map, &candidate) {
                return Some(found);
            }
        }
    }

    for init in ["init.luau", "init.lua"] {
        let candidate = raw.join(init);
        if let Some(found) = lookup_exact_path(path_map, &candidate) {
            return Some(found);
        }
    }

    None
}

fn lookup_exact_path(
    path_map: &HashMap<PathBuf, ResolvedTarget>,
    path: &Path,
) -> Option<ResolvedTarget> {
    let key = normalize_lookup_path(path);
    path_map.get(&key).cloned()
}

fn normalize_lookup_path(path: &Path) -> PathBuf {
    if let Ok(canonical) = fs::canonicalize(path) {
        return canonical;
    }
    if let Ok(abs) = std::path::absolute(path) {
        return abs.components().collect();
    }
    path.components().collect()
}

/// Render a Roblox `.config` ModuleScript defining the given aliases.
pub fn render_config_module(aliases: &BTreeMap<String, String>) -> String {
    let mut out = String::from("return {\n\tluau = {\n\t\taliases = {\n");
    for (name, target) in aliases {
        out.push_str("\t\t\t[");
        push_luau_string(&mut out, name);
        out.push_str("] = ");
        push_luau_string(&mut out, target);
        out.push_str(",\n");
    }
    out.push_str("\t\t},\n\t},\n}\n");
    out
}

fn push_luau_string(out: &mut String, value: &str) {
    out.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other => out.push(other),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;
    use librojo::ServeSession;
    use librojo::memofs::Vfs;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp_project(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "evi-aliases-{}-{}-{name}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write_file(path: &Path, contents: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(path, contents).unwrap();
    }

    #[test]
    fn validates_alias_names() {
        for valid in ["client", "Vide", "my-lib", "foo_bar", "v1.0"] {
            assert!(is_valid_alias(valid), "{valid}");
        }
        for invalid in ["", ".", "..", "a/b", "a\\b", "@client", "bad name"] {
            assert!(!is_valid_alias(invalid), "{invalid}");
        }
    }

    #[test]
    fn merges_configured_aliases_case_insensitively() {
        let primary = BTreeMap::from([
            ("Client".to_string(), "src/client".to_string()),
            ("Vide".to_string(), "modules/Vide".to_string()),
        ]);
        let fallback = BTreeMap::from([
            ("client".to_string(), "other/client".to_string()),
            ("shared".to_string(), "src/shared".to_string()),
        ]);
        let merged = merge_configured(&primary, &fallback);
        assert_eq!(
            merged,
            BTreeMap::from([
                ("Client".to_string(), "src/client".to_string()),
                ("Vide".to_string(), "modules/Vide".to_string()),
                ("shared".to_string(), "src/shared".to_string()),
            ])
        );
    }

    #[test]
    fn discovers_non_namespaced_wally_packages_with_realm_priority() {
        let dir = temp_project("discover");
        write_file(&dir.join("Packages/Vide.lua"), "return {}\n");
        write_file(&dir.join("Packages/Charm.lua"), "return {}\n");
        write_file(&dir.join("Packages/init.lua"), "return {}\n");
        write_file(&dir.join("Packages/.config.luau"), "return {}\n");
        write_file(&dir.join("Packages/self.lua"), "return {}\n");
        write_file(&dir.join("Packages/game.lua"), "return {}\n");
        write_file(&dir.join("Packages/_Index/foo/init.lua"), "return {}\n");
        write_file(&dir.join("ServerPackages/Lyra.lua"), "return {}\n");
        write_file(&dir.join("ServerPackages/vide.lua"), "return {}\n");
        write_file(&dir.join("DevPackages/JestGlobals.lua"), "return {}\n");

        let packages = discover_packages(&dir);
        let names: Vec<&str> = packages.keys().map(String::as_str).collect();
        assert_eq!(names, vec!["Charm", "JestGlobals", "Lyra", "Vide"]);
        assert!(packages["Vide"].ends_with("Packages/Vide.lua"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn injects_config_into_services_and_starter_player_scripts() {
        let dir = temp_project("inject");
        write_file(
            &dir.join("default.project.json"),
            r#"{
  "name": "game",
  "tree": {
    "$className": "DataModel",
    "ReplicatedStorage": {
      "Shared": { "$path": "src/shared" },
      "Packages": { "$path": "Packages" }
    },
    "ServerScriptService": {
      "Server": { "$path": "src/server" }
    },
    "StarterPlayer": {
      "StarterPlayerScripts": {
        "Client": { "$path": "src/client" }
      }
    },
    "Workspace": {
      "$path": "src/workspace"
    }
  }
}"#,
        );
        write_file(&dir.join("src/shared/Hello.luau"), "return {}\n");
        write_file(&dir.join("src/server/init.server.luau"), "print(1)\n");
        write_file(&dir.join("src/client/init.client.luau"), "print(2)\n");
        write_file(
            &dir.join("src/workspace/Floor.model.json"),
            r#"{ "ClassName": "Part" }"#,
        );
        write_file(&dir.join("Packages/Vide.lua"), "return {}\n");

        let configured = BTreeMap::from([(
            "jest".to_string(),
            "@game/ReplicatedStorage/Jest".to_string(),
        )]);

        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let hook = tree_hook(dir.clone(), vec![PathBuf::from("src")], configured);
        let session =
            ServeSession::new_with_hook(vfs, dir.join("default.project.json"), Some(hook)).unwrap();
        let tree = session.tree();
        let root_id = tree.get_root_id();

        let child_named = |parent: Ref, name: &str| -> Option<Ref> {
            tree.get_instance(parent)?
                .children()
                .iter()
                .copied()
                .find(|&id| tree.get_instance(id).is_some_and(|i| i.name() == name))
        };
        let config_source = |container: Ref| -> Option<String> {
            let id = child_named(container, CONFIG_MODULE_NAME)?;
            let inst = tree.get_instance(id)?;
            assert_eq!(inst.class_name(), "ModuleScript");
            match inst.properties().get(&ustr("Source")) {
                Some(Variant::String(source)) => Some(source.clone()),
                _ => None,
            }
        };

        let rs = child_named(root_id, "ReplicatedStorage").unwrap();
        let sss = child_named(root_id, "ServerScriptService").unwrap();
        let sp = child_named(root_id, "StarterPlayer").unwrap();
        let sps = child_named(sp, "StarterPlayerScripts").unwrap();
        let ws = child_named(root_id, "Workspace").unwrap();

        let expected_service = render_config_module(&BTreeMap::from([
            (
                "Vide".to_string(),
                "@game/ReplicatedStorage/Packages/Vide".to_string(),
            ),
            (
                "client".to_string(),
                "@game/StarterPlayer/StarterPlayerScripts/Client".to_string(),
            ),
            (
                "jest".to_string(),
                "@game/ReplicatedStorage/Jest".to_string(),
            ),
            (
                "server".to_string(),
                "@game/ServerScriptService/Server".to_string(),
            ),
            (
                "shared".to_string(),
                "@game/ReplicatedStorage/Shared".to_string(),
            ),
            ("workspace".to_string(), "@game/Workspace".to_string()),
        ]));
        let expected_client = render_config_module(&BTreeMap::from([
            (
                "Vide".to_string(),
                "@game/ReplicatedStorage/Packages/Vide".to_string(),
            ),
            ("client".to_string(), "./Client".to_string()),
            (
                "jest".to_string(),
                "@game/ReplicatedStorage/Jest".to_string(),
            ),
            (
                "server".to_string(),
                "@game/ServerScriptService/Server".to_string(),
            ),
            (
                "shared".to_string(),
                "@game/ReplicatedStorage/Shared".to_string(),
            ),
            ("workspace".to_string(), "@game/Workspace".to_string()),
        ]));

        assert_eq!(
            config_source(rs).as_deref(),
            Some(expected_service.as_str())
        );
        assert_eq!(
            config_source(sss).as_deref(),
            Some(expected_service.as_str())
        );
        assert_eq!(
            config_source(sps).as_deref(),
            Some(expected_client.as_str())
        );
        assert!(config_source(sp).is_none());
        assert!(config_source(ws).is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn user_alias_overrides_package_and_user_config_is_preserved() {
        let dir = temp_project("override");
        write_file(
            &dir.join("default.project.json"),
            r#"{
  "name": "game",
  "tree": {
    "$className": "DataModel",
    "ReplicatedStorage": {
      "$path": "src/rs"
    },
    "ServerScriptService": {
      "Server": { "$path": "src/server" }
    }
  }
}"#,
        );
        write_file(
            &dir.join("src/rs/.config.luau"),
            "return { luau = { aliases = { custom = \"./custom\" } } }\n",
        );
        write_file(&dir.join("src/rs/modules/Vide.luau"), "return {}\n");
        write_file(&dir.join("src/rs/Packages/Vide.lua"), "return {}\n");
        write_file(&dir.join("Packages/Vide.lua"), "return {}\n");
        write_file(&dir.join("src/server/init.server.luau"), "print(1)\n");

        let configured = BTreeMap::from([("Vide".to_string(), "src/rs/modules/Vide".to_string())]);

        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let hook = tree_hook(dir.clone(), vec![PathBuf::from("src")], configured);
        let session =
            ServeSession::new_with_hook(vfs, dir.join("default.project.json"), Some(hook)).unwrap();
        let tree = session.tree();
        let root_id = tree.get_root_id();

        let child_named = |parent: Ref, name: &str| -> Option<Ref> {
            tree.get_instance(parent)?
                .children()
                .iter()
                .copied()
                .find(|&id| tree.get_instance(id).is_some_and(|i| i.name() == name))
        };

        let rs = child_named(root_id, "ReplicatedStorage").unwrap();
        let rs_cfg = tree
            .get_instance(child_named(rs, ".config").unwrap())
            .unwrap();
        assert_eq!(
            rs_cfg.properties().get(&ustr("Source")),
            Some(&Variant::String(
                "return { luau = { aliases = { custom = \"./custom\" } } }\n".to_string()
            ))
        );

        let sss = child_named(root_id, "ServerScriptService").unwrap();
        let sss_cfg = tree
            .get_instance(child_named(sss, ".config").unwrap())
            .unwrap();
        let Variant::String(source) = sss_cfg.properties().get(&ustr("Source")).unwrap() else {
            panic!("missing source");
        };
        assert!(
            source.contains("[\"Vide\"] = \"@game/ReplicatedStorage/modules/Vide\""),
            "{source}"
        );

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn sync_tree_is_idempotent_and_updates_when_packages_change() {
        let dir = temp_project("idempotent");
        write_file(
            &dir.join("default.project.json"),
            r#"{
  "name": "game",
  "tree": {
    "$className": "DataModel",
    "ReplicatedStorage": {
      "Packages": { "$path": "Packages" }
    }
  }
}"#,
        );
        write_file(&dir.join("Packages/Vide.lua"), "return {}\n");

        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let src_dirs = vec![PathBuf::from("src")];
        let configured = BTreeMap::new();
        let hook = tree_hook(dir.clone(), src_dirs.clone(), configured.clone());
        let session =
            ServeSession::new_with_hook(vfs, dir.join("default.project.json"), Some(hook)).unwrap();

        let mut tree = session.tree();
        assert!(sync_tree(&mut tree, &dir, &src_dirs, &configured).is_none());

        // Adding another configured alias updates existing .config in place.
        let updated = BTreeMap::from([(
            "jest".to_string(),
            "@game/ReplicatedStorage/Jest".to_string(),
        )]);
        let patch = sync_tree(&mut tree, &dir, &src_dirs, &updated).expect("update patch");
        assert!(patch.added.is_empty());
        assert!(patch.removed.is_empty());
        assert_eq!(patch.updated.len(), 1);
        assert!(sync_tree(&mut tree, &dir, &src_dirs, &updated).is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
