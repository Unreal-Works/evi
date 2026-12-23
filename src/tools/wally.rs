use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use libwally::Args;
use libwally::commands::{GlobalOptions, InstallSubcommand, PackageSpec};
use libwally::installation::InstallationContext;
use libwally::lockfile::Lockfile;
use libwally::manifest::{MANIFEST_FILE_NAME, Manifest};
use libwally::package_id::PackageId;
use libwally::package_name::PackageName;
use libwally::package_req::PackageReq;
use libwally::package_source::{PackageSource, PackageSourceMap, PackageSourceProvider, Registry};
use libwally::resolution;
use structopt::StructOpt;
use toml_edit::{DocumentMut, Item, Table, value};

use crate::config::ToolEntry;
use crate::tools::package_types;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DependencySection {
    Dependencies,
    Dev,
    Server,
}

impl DependencySection {
    pub fn table_name(self) -> &'static str {
        match self {
            DependencySection::Dependencies => "dependencies",
            DependencySection::Dev => "dev-dependencies",
            DependencySection::Server => "server-dependencies",
        }
    }

    fn flag_hint(self) -> &'static str {
        match self {
            DependencySection::Dependencies => "dependencies",
            DependencySection::Dev => "dev-dependencies (pass --dev)",
            DependencySection::Server => "server-dependencies (pass --server)",
        }
    }

    const ALL: [DependencySection; 3] = [
        DependencySection::Dependencies,
        DependencySection::Dev,
        DependencySection::Server,
    ];
}

#[derive(Debug, PartialEq, Eq)]
struct AddSpec {
    name: PackageName,
    version_req: Option<String>,
}

pub fn run_raw(entry: &ToolEntry, extra_args: &[String]) -> Result<()> {
    let mut args = vec!["wally".to_string()];
    args.extend_from_slice(&entry.args);
    args.extend_from_slice(extra_args);
    let parsed = match Args::from_iter_safe(args) {
        Ok(parsed) => parsed,
        Err(err) => {
            if !err.use_stderr() {
                println!("{err}");
                return Ok(());
            }
            return Err(err.into());
        }
    };
    spawn_wally(move || parsed.run())
}

pub fn add(
    packages: &[String],
    section: DependencySection,
    alias_override: Option<&str>,
    no_sync: bool,
) -> Result<()> {
    if let Some(alias) = alias_override {
        if alias.trim().is_empty() {
            bail!("--name cannot be empty");
        }
        if packages.len() != 1 {
            bail!("--name can only be used when adding a single package");
        }
    }

    let packages = packages.to_vec();
    let alias_override = alias_override.map(str::to_string);
    spawn_wally(move || {
        let project_path = PathBuf::from(".");
        let manifest = Manifest::load(&project_path)
            .with_context(|| format!("failed to load {MANIFEST_FILE_NAME}"))?;

        let parsed_specs: Vec<AddSpec> = packages
            .iter()
            .map(|raw| parse_add_spec(raw))
            .collect::<Result<_>>()?;

        let mut sources: Option<PackageSourceMap> = None;
        let mut resolved_entries = Vec::with_capacity(parsed_specs.len());

        for spec in parsed_specs {
            let version_req = match spec.version_req {
                Some(req) => req,
                None => {
                    let map = match sources.as_ref() {
                        Some(map) => map,
                        None => {
                            let map = build_package_sources(&manifest.package.registry)?;
                            sources.insert(map)
                        }
                    };
                    resolve_latest_version(map, &spec.name)?
                }
            };
            resolved_entries.push((spec.name, version_req));
        }

        let manifest_path = project_path.join(MANIFEST_FILE_NAME);
        let original = fs::read_to_string(&manifest_path)
            .with_context(|| format!("failed to read {}", manifest_path.display()))?;
        let (updated, added) = apply_add_edits(
            &original,
            section,
            &resolved_entries,
            alias_override.as_deref(),
        )?;
        fs::write(&manifest_path, updated)
            .with_context(|| format!("failed to write {}", manifest_path.display()))?;

        for (alias, req) in added {
            tracing::info!(
                section = section.table_name(),
                alias,
                package = req,
                "added dependency"
            );
        }

        if !no_sync {
            sync_in_dir(&project_path, false)?;
        }

        Ok(())
    })
}

pub fn remove(packages: &[String], section: DependencySection, no_sync: bool) -> Result<()> {
    let packages = packages.to_vec();
    spawn_wally(move || {
        let project_path = PathBuf::from(".");
        let manifest_path = project_path.join(MANIFEST_FILE_NAME);
        let original = fs::read_to_string(&manifest_path)
            .with_context(|| format!("failed to read {}", manifest_path.display()))?;

        let (updated, removed) = apply_remove_edits(&original, section, &packages)?;
        fs::write(&manifest_path, updated)
            .with_context(|| format!("failed to write {}", manifest_path.display()))?;

        for (alias, req) in removed {
            tracing::info!(
                section = section.table_name(),
                alias,
                package = req,
                "removed dependency"
            );
        }

        if !no_sync {
            sync_in_dir(&project_path, false)?;
        }

        Ok(())
    })
}

pub fn sync(locked: bool) -> Result<()> {
    spawn_wally(move || sync_in_dir(Path::new("."), locked))
}

pub fn lock(upgrade: bool, upgrade_packages: &[String], check: bool) -> Result<()> {
    let upgrade_packages = upgrade_packages.to_vec();
    spawn_wally(move || lock_in_dir(Path::new("."), upgrade, &upgrade_packages, check))
}

// libwally uses reqwest::blocking internally, which panics if dropped on a tokio runtime thread.
fn spawn_wally<F>(job: F) -> Result<()>
where
    F: FnOnce() -> Result<()> + Send + 'static,
{
    std::thread::spawn(job)
        .join()
        .map_err(|_| anyhow::anyhow!("wally task panicked"))?
}

fn build_package_sources(registry_spec: &str) -> Result<PackageSourceMap> {
    let default_registry = Box::new(PackageSource::Registry(Registry::from_registry_spec(
        registry_spec,
    )?));
    let mut package_sources = PackageSourceMap::new(default_registry);
    package_sources.add_fallbacks()?;
    Ok(package_sources)
}

fn parse_add_spec(raw: &str) -> Result<AddSpec> {
    if let Some((_, version_req)) = raw.split_once('@') {
        let req: PackageReq = raw
            .parse()
            .with_context(|| format!("invalid package requirement '{raw}'"))?;
        Ok(AddSpec {
            name: req.name().clone(),
            version_req: Some(version_req.to_string()),
        })
    } else {
        let name: PackageName = raw
            .parse()
            .with_context(|| format!("invalid package name '{raw}'"))?;
        Ok(AddSpec {
            name,
            version_req: None,
        })
    }
}

fn resolve_latest_version(sources: &PackageSourceMap, name: &PackageName) -> Result<String> {
    let query_req: PackageReq = format!("{name}@*").parse()?;
    for source_id in sources.source_order() {
        let Some(source) = sources.get(source_id) else {
            continue;
        };
        let versions = match source.query(&query_req) {
            Ok(versions) => versions,
            Err(_) => continue,
        };
        if versions.is_empty() {
            continue;
        }
        // Prefer the highest stable release and fall back to prereleases if none exist.
        let best = versions
            .iter()
            .filter(|manifest| manifest.package.version.pre.is_empty())
            .max_by(|a, b| a.package.version.cmp(&b.package.version))
            .or_else(|| {
                versions
                    .iter()
                    .max_by(|a, b| a.package.version.cmp(&b.package.version))
            });
        if let Some(manifest) = best {
            return Ok(manifest.package.version.to_string());
        }
    }

    bail!("package '{name}' was not found in the configured registry")
}

fn apply_add_edits(
    toml_source: &str,
    section: DependencySection,
    entries: &[(PackageName, String)],
    alias_override: Option<&str>,
) -> Result<(String, Vec<(String, String)>)> {
    let mut doc: DocumentMut = toml_source
        .parse()
        .with_context(|| format!("failed to parse {MANIFEST_FILE_NAME}"))?;

    let table_name = section.table_name();
    if !doc.contains_key(table_name) {
        doc[table_name] = Item::Table(Table::new());
    }
    let table = doc[table_name]
        .as_table_mut()
        .with_context(|| format!("[{table_name}] in {MANIFEST_FILE_NAME} must be a table"))?;

    let mut added = Vec::with_capacity(entries.len());
    for (name, version_req) in entries {
        let req_str = format!("{name}@{version_req}");
        let alias = match alias_override {
            Some(explicit) => explicit.to_string(),
            None => find_alias_by_package_name(table, &name.to_string())
                .unwrap_or_else(|| name.name().to_string()),
        };
        table[&alias] = value(req_str.as_str());
        added.push((alias, req_str));
    }

    Ok((doc.to_string(), added))
}

fn apply_remove_edits(
    toml_source: &str,
    section: DependencySection,
    targets: &[String],
) -> Result<(String, Vec<(String, String)>)> {
    let mut doc: DocumentMut = toml_source
        .parse()
        .with_context(|| format!("failed to parse {MANIFEST_FILE_NAME}"))?;

    let table_name = section.table_name();
    let mut removed = Vec::with_capacity(targets.len());

    for target in targets {
        let found_key = doc
            .get(table_name)
            .and_then(Item::as_table)
            .and_then(|table| find_matching_key(table, target));

        let Some(key) = found_key else {
            let other = find_in_other_section(&doc, section, target);
            if let Some(other_section) = other {
                bail!(
                    "dependency '{target}' is not in [{table_name}], it is in {}",
                    other_section.flag_hint()
                );
            }
            bail!("dependency '{target}' not found in [{table_name}]");
        };

        let table = doc[table_name]
            .as_table_mut()
            .with_context(|| format!("[{table_name}] in {MANIFEST_FILE_NAME} must be a table"))?;
        let req = table
            .remove(&key)
            .and_then(|item| item.as_str().map(str::to_string))
            .unwrap_or_default();
        removed.push((key, req));
    }

    Ok((doc.to_string(), removed))
}

fn find_matching_key(table: &Table, target: &str) -> Option<String> {
    if table.contains_key(target) {
        return Some(target.to_string());
    }
    find_alias_by_package_name(table, target)
}

fn find_alias_by_package_name(table: &Table, package_name: &str) -> Option<String> {
    let prefix = format!("{package_name}@");
    table.iter().find_map(|(key, item)| {
        item.as_str()
            .is_some_and(|val| val.starts_with(&prefix))
            .then(|| key.to_string())
    })
}

fn find_in_other_section(
    doc: &DocumentMut,
    exclude: DependencySection,
    target: &str,
) -> Option<DependencySection> {
    DependencySection::ALL.into_iter().find(|&section| {
        section != exclude
            && doc
                .get(section.table_name())
                .and_then(Item::as_table)
                .is_some_and(|table| find_matching_key(table, target).is_some())
    })
}

fn sync_in_dir(project_path: &Path, locked: bool) -> Result<()> {
    install_in_dir(project_path, locked)?;
    package_types::export(project_path)
}

fn install_in_dir(project_path: &Path, locked: bool) -> Result<()> {
    if !locked {
        return InstallSubcommand {
            project_path: project_path.to_path_buf(),
        }
        .run(GlobalOptions::default());
    }

    let manifest = Manifest::load(project_path)?;
    let existing = Lockfile::load(project_path)?
        .ok_or_else(|| anyhow::anyhow!("wally.lock is missing (run `evi lock` first)"))?;
    let existing_ids: BTreeSet<PackageId> = existing.as_ids().collect();

    let package_sources = build_package_sources(&manifest.package.registry)?;
    let resolved = resolution::resolve(&manifest, &existing_ids, &package_sources)?;
    let resolved_lockfile = Lockfile::from_resolve(&resolved);
    let resolved_ids: BTreeSet<PackageId> = resolved_lockfile.as_ids().collect();

    if existing_ids != resolved_ids {
        bail!("wally.lock is out of date with {MANIFEST_FILE_NAME} (run `evi lock` to update)");
    }

    let root_package_id = manifest.package_id();
    let installation = InstallationContext::new(
        project_path,
        manifest.place.shared_packages,
        manifest.place.server_packages,
    );
    installation.clean()?;
    installation.install(package_sources, root_package_id, resolved)?;
    Ok(())
}

fn lock_in_dir(
    project_path: &Path,
    upgrade: bool,
    upgrade_packages: &[String],
    check: bool,
) -> Result<()> {
    let manifest = Manifest::load(project_path)?;
    let existing = Lockfile::load(project_path)?;
    if check && existing.is_none() {
        bail!("wally.lock is missing (run `evi lock` to generate it)");
    }

    let specs: Vec<PackageSpec> = upgrade_packages
        .iter()
        .map(|raw| raw.parse::<PackageSpec>())
        .collect::<Result<_>>()?;

    let existing_ids: BTreeSet<PackageId> = existing
        .as_ref()
        .map(|lockfile| lockfile.as_ids().collect())
        .unwrap_or_default();

    let try_to_use = if upgrade {
        BTreeSet::new()
    } else if specs.is_empty() {
        existing_ids.clone()
    } else {
        existing_ids
            .iter()
            .filter(|id| !package_matches_specs(id, &specs))
            .cloned()
            .collect()
    };

    let package_sources = build_package_sources(&manifest.package.registry)?;
    let resolved = resolution::resolve(&manifest, &try_to_use, &package_sources)?;
    let new_lockfile = Lockfile::from_resolve(&resolved);
    let new_ids: BTreeSet<PackageId> = new_lockfile.as_ids().collect();

    if check {
        if existing_ids != new_ids {
            bail!("wally.lock is out of date with {MANIFEST_FILE_NAME} (run `evi lock` to update)");
        }
        tracing::info!("wally.lock is up to date");
        return Ok(());
    }

    new_lockfile.save(project_path)?;
    let count = resolved.activated.len().saturating_sub(1);
    tracing::info!(packages = count, "updated wally.lock");
    Ok(())
}

fn package_matches_specs(package_id: &PackageId, specs: &[PackageSpec]) -> bool {
    specs.iter().any(|spec| match spec {
        PackageSpec::Named(name) => package_id.name() == name,
        PackageSpec::Required(req) => req.matches_id(package_id),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_MANIFEST: &str = r#"[package]
name = "example/game"
version = "0.1.0"
registry = "https://github.com/UpliftGames/wally-index"
realm = "shared"

[dependencies]
Promise = "evaera/promise@=4.0.0"
"#;

    #[test]
    fn parses_add_specs_with_and_without_version() {
        let bare = parse_add_spec("evaera/promise").unwrap();
        assert_eq!(bare.name.to_string(), "evaera/promise");
        assert_eq!(bare.version_req, None);

        let pinned = parse_add_spec("evaera/promise@=4.0.0").unwrap();
        assert_eq!(pinned.name.to_string(), "evaera/promise");
        assert_eq!(pinned.version_req.as_deref(), Some("=4.0.0"));

        assert!(parse_add_spec("promise").is_err());
        assert!(parse_add_spec("evaera/promise@").is_err());
    }

    #[test]
    fn apply_add_edits_inserts_and_updates_existing_alias() {
        let entries = vec![
            (
                "evaera/promise".parse::<PackageName>().unwrap(),
                "^4.0.0".to_string(),
            ),
            (
                "centau/vide".parse::<PackageName>().unwrap(),
                "0.4.0".to_string(),
            ),
        ];

        let (updated, added) = apply_add_edits(
            SAMPLE_MANIFEST,
            DependencySection::Dependencies,
            &entries,
            None,
        )
        .unwrap();

        assert!(updated.contains("Promise = \"evaera/promise@^4.0.0\""));
        assert!(!updated.contains("promise = \"evaera/promise@^4.0.0\""));
        assert!(updated.contains("vide = \"centau/vide@0.4.0\""));
        assert_eq!(added.len(), 2);
    }

    #[test]
    fn apply_add_edits_creates_dev_section_and_supports_override() {
        let entries = vec![(
            "evaera/testez".parse::<PackageName>().unwrap(),
            "0.4.1".to_string(),
        )];

        let (updated, added) = apply_add_edits(
            SAMPLE_MANIFEST,
            DependencySection::Dev,
            &entries,
            Some("TestEZ"),
        )
        .unwrap();

        assert!(updated.contains("[dev-dependencies]"));
        assert!(updated.contains("TestEZ = \"evaera/testez@0.4.1\""));
        assert_eq!(
            added,
            vec![("TestEZ".to_string(), "evaera/testez@0.4.1".to_string())]
        );
    }

    #[test]
    fn apply_remove_edits_matches_alias_or_package_name() {
        let (by_alias, removed) = apply_remove_edits(
            SAMPLE_MANIFEST,
            DependencySection::Dependencies,
            &["Promise".to_string()],
        )
        .unwrap();
        assert!(!by_alias.contains("evaera/promise"));
        assert_eq!(
            removed,
            vec![("Promise".to_string(), "evaera/promise@=4.0.0".to_string())]
        );

        let (by_pkg, _) = apply_remove_edits(
            SAMPLE_MANIFEST,
            DependencySection::Dependencies,
            &["evaera/promise".to_string()],
        )
        .unwrap();
        assert!(!by_pkg.contains("evaera/promise"));
    }

    #[test]
    fn apply_remove_edits_hints_when_dependency_is_in_another_section() {
        let err = apply_remove_edits(
            SAMPLE_MANIFEST,
            DependencySection::Dev,
            &["Promise".to_string()],
        )
        .unwrap_err();
        assert!(err.to_string().contains("dependencies"), "{err}");
    }
}
