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
use libwally::resolution::{self, Resolve};
use structopt::StructOpt;
use toml_edit::{DocumentMut, InlineTable, Item, Table, value};

use crate::config::ToolEntry;
use crate::lock::{GitCommits, LOCK_FILE, Lock};
use crate::tools::git_packages::{self, Mirror};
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

    /// The table for packages from Git, which Wally itself skips.
    pub fn git_table_name(self) -> &'static str {
        match self {
            DependencySection::Dependencies => "git-dependencies",
            DependencySection::Dev => "git-dev-dependencies",
            DependencySection::Server => "git-server-dependencies",
        }
    }

    fn table_names(self) -> [&'static str; 2] {
        [self.table_name(), self.git_table_name()]
    }

    fn flag_hint(self) -> &'static str {
        match self {
            DependencySection::Dependencies => "dependencies",
            DependencySection::Dev => "dev-dependencies (pass --dev)",
            DependencySection::Server => "server-dependencies (pass --server)",
        }
    }

    pub const ALL: [DependencySection; 3] = [
        DependencySection::Dependencies,
        DependencySection::Dev,
        DependencySection::Server,
    ];
}

pub struct AddOptions {
    pub section: DependencySection,
    pub alias: Option<String>,
    /// Of a Git repository, as is `path`.
    pub rev: Option<String>,
    pub path: Option<String>,
    pub no_sync: bool,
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

pub fn add(packages: &[String], options: AddOptions) -> Result<()> {
    if let Some(alias) = &options.alias {
        if alias.trim().is_empty() {
            bail!("--name cannot be empty");
        }
        if packages.len() != 1 {
            bail!("--name can only be used when adding a single package");
        }
    }
    let (urls, names): (Vec<String>, Vec<String>) = packages
        .iter()
        .cloned()
        .partition(|package| git_packages::is_url(package));
    if (options.rev.is_some() || options.path.is_some()) && (urls.len(), names.len()) != (1, 0) {
        bail!("--rev and --path can only be used when adding a single Git repository");
    }

    spawn_wally(move || {
        let project_path = PathBuf::from(".");
        let manifest_path = project_path.join(MANIFEST_FILE_NAME);
        // Only written along with the packages, once those are found.
        let is_new = !manifest_path.exists();
        let original = if is_new {
            new_manifest(&project_path)
        } else {
            fs::read_to_string(&manifest_path)
                .with_context(|| format!("failed to read {}", manifest_path.display()))?
        };
        let manifest = Manifest::from_slice(original.as_bytes())
            .with_context(|| format!("failed to load {MANIFEST_FILE_NAME}"))?;

        let parsed_specs: Vec<AddSpec> = names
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

        // Their names are in the repositories.
        let git_dependencies = urls
            .into_iter()
            .map(|git| git_packages::Dependency {
                alias: String::new(),
                section: options.section,
                source: git_packages::Source {
                    git,
                    rev: options.rev.clone(),
                    path: options.path.clone(),
                },
            })
            .collect::<Vec<_>>();
        let git_sources: Vec<_> = git_dependencies
            .iter()
            .map(|dependency| dependency.source.clone())
            .collect();
        let git_packages = git_packages::load(git_dependencies, &GitCommits::new())?;
        let git_entries: Vec<_> = git_packages
            .iter()
            .map(|package| package.manifest.package.name.clone())
            .zip(git_sources)
            .collect();

        let alias = options.alias.as_deref();
        let (updated, mut added) =
            apply_add_edits(&original, options.section, &resolved_entries, alias)?;
        let (updated, added_git) = apply_git_edits(&updated, options.section, &git_entries, alias)?;
        added.extend(added_git);
        git_packages::read(&updated)?;
        fs::write(&manifest_path, updated)
            .with_context(|| format!("failed to write {}", manifest_path.display()))?;
        if is_new {
            tracing::info!(path = MANIFEST_FILE_NAME, "created file");
        }

        for (alias, req) in added {
            tracing::info!(
                section = options.section.table_name(),
                alias,
                package = req,
                "added dependency"
            );
        }

        if !options.no_sync {
            let mut commits = Lock::load(&project_path.join(LOCK_FILE))?.git;
            for (url, revs) in git_packages::commits(&git_packages) {
                commits.entry(url).or_default().extend(revs);
            }
            save_commits(&project_path, commits)?;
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

/// Make a wally.toml in the current directory if it has none.
pub fn ensure_manifest() -> Result<()> {
    let path = Path::new(MANIFEST_FILE_NAME);
    if path.exists() {
        return Ok(());
    }
    fs::write(path, new_manifest(Path::new(".")))
        .with_context(|| format!("failed to write {MANIFEST_FILE_NAME}"))?;
    tracing::info!(path = MANIFEST_FILE_NAME, "created file");
    Ok(())
}

/// The wally.toml of a project without packages, named after its folder. Wally needs a
/// scope too, but only uses it to publish.
fn new_manifest(project_path: &Path) -> String {
    let name = project_path
        .canonicalize()
        .ok()
        .and_then(|path| git_packages::clean_name(&path.file_name()?.to_string_lossy()))
        .unwrap_or_else(|| "project".to_string());
    format!(
        "[package]\nname = \"game/{name}\"\nversion = \"0.1.0\"\n\
         registry = \"https://github.com/UpliftGames/wally-index\"\nrealm = \"shared\"\n"
    )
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

    if entries.is_empty() {
        return Ok((doc.to_string(), Vec::new()));
    }
    let table = table_mut(&mut doc, section.table_name())?;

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

fn apply_git_edits(
    toml_source: &str,
    section: DependencySection,
    entries: &[(PackageName, git_packages::Source)],
    alias_override: Option<&str>,
) -> Result<(String, Vec<(String, String)>)> {
    if entries.is_empty() {
        return Ok((toml_source.to_string(), Vec::new()));
    }
    let mut doc: DocumentMut = toml_source
        .parse()
        .with_context(|| format!("failed to parse {MANIFEST_FILE_NAME}"))?;
    let table = table_mut(&mut doc, section.git_table_name())?;

    let mut added = Vec::with_capacity(entries.len());
    for (name, source) in entries {
        // One repository can have several packages.
        let existing = table.iter().find_map(|(key, item)| {
            let path = item.get("path").and_then(Item::as_str);
            (is_repository(item, &source.git) && path == source.path.as_deref())
                .then(|| key.to_string())
        });
        let alias = alias_override
            .map(str::to_string)
            .or(existing)
            .unwrap_or_else(|| name.name().to_string());
        let mut entry = InlineTable::new();
        entry.insert("git", source.git.as_str().into());
        if let Some(rev) = &source.rev {
            entry.insert("rev", rev.as_str().into());
        }
        if let Some(path) = &source.path {
            entry.insert("path", path.as_str().into());
        }
        table[&alias] = value(entry);
        added.push((alias, source.git.clone()));
    }

    Ok((doc.to_string(), added))
}

fn table_mut<'a>(doc: &'a mut DocumentMut, name: &str) -> Result<&'a mut Table> {
    if !doc.contains_key(name) {
        doc[name] = Item::Table(Table::new());
    }
    doc[name]
        .as_table_mut()
        .with_context(|| format!("[{name}] in {MANIFEST_FILE_NAME} must be a table"))
}

/// Whether a dependency is the package from this Git repository.
fn is_repository(dependency: &Item, url: &str) -> bool {
    dependency
        .get("git")
        .and_then(Item::as_str)
        .is_some_and(|git| git_packages::same_url(git, url))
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
        let Some((table_name, key)) = find_in_section(&doc, section, target) else {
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
            .and_then(|item| {
                let package = item.as_str().or_else(|| item.get("git")?.as_str());
                package.map(str::to_string)
            })
            .unwrap_or_default();
        removed.push((key, req));
    }

    Ok((doc.to_string(), removed))
}

fn find_matching_key(table: &Table, target: &str) -> Option<String> {
    if table.contains_key(target) {
        return Some(target.to_string());
    }
    find_alias_by_package_name(table, target).or_else(|| {
        table
            .iter()
            .find(|(_, item)| is_repository(item, target))
            .map(|(key, _)| key.to_string())
    })
}

/// The table and the key of a dependency.
fn find_in_section(
    doc: &DocumentMut,
    section: DependencySection,
    target: &str,
) -> Option<(&'static str, String)> {
    section.table_names().into_iter().find_map(|name| {
        let table = doc.get(name)?.as_table()?;
        Some((name, find_matching_key(table, target)?))
    })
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
    DependencySection::ALL
        .into_iter()
        .find(|&section| section != exclude && find_in_section(doc, section, target).is_some())
}

fn sync_in_dir(project_path: &Path, locked: bool) -> Result<()> {
    install_in_dir(project_path, locked)?;
    package_types::export(project_path)
}

/// Whether the project in the current directory has packages from Git.
pub fn has_git_dependencies() -> Result<bool> {
    Ok(Path::new(MANIFEST_FILE_NAME).exists() && !git_dependencies(Path::new("."))?.is_empty())
}

fn git_dependencies(project_path: &Path) -> Result<Vec<git_packages::Dependency>> {
    let path = project_path.join(MANIFEST_FILE_NAME);
    let manifest =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    git_packages::read(&manifest)
}

fn save_commits(project_path: &Path, commits: GitCommits) -> Result<()> {
    let path = project_path.join(LOCK_FILE);
    let mut lock = Lock::load(&path)?;
    if lock.git == commits {
        return Ok(());
    }
    lock.git = commits;
    lock.save(&path)
}

/// The dependencies of a project and where they come from.
struct Dependencies {
    manifest: Manifest,
    sources: PackageSourceMap,
    /// Only there with packages from Git. `sources` is this folder then.
    mirror: Option<Mirror>,
}

impl Dependencies {
    fn new(mut manifest: Manifest, git: Vec<git_packages::Package>) -> Result<Self> {
        let mut sources = build_package_sources(&manifest.package.registry)?;
        let mut mirror = None;
        if !git.is_empty() {
            let new = Mirror::new(&mut manifest, git, sources)?;
            sources = new.sources();
            mirror = Some(new);
        }
        Ok(Self {
            manifest,
            sources,
            mirror,
        })
    }

    fn resolve(&self, try_to_use: &BTreeSet<PackageId>) -> Result<Resolve> {
        resolution::resolve(&self.manifest, try_to_use, &self.sources)
    }

    fn install(self, project_path: &Path, resolved: Resolve) -> Result<()> {
        if let Some(mirror) = &self.mirror {
            mirror.download(&resolved)?;
        }
        let root_package_id = self.manifest.package_id();
        let installation = InstallationContext::new(
            project_path,
            self.manifest.place.shared_packages,
            self.manifest.place.server_packages,
        );
        installation.clean()?;
        installation.install(self.sources, root_package_id, resolved)
    }
}

fn install_in_dir(project_path: &Path, locked: bool) -> Result<()> {
    let git = git_dependencies(project_path)?;
    if !locked && git.is_empty() {
        save_commits(project_path, GitCommits::new())?;
        return InstallSubcommand {
            project_path: project_path.to_path_buf(),
        }
        .run(GlobalOptions::default());
    }

    let manifest = Manifest::load(project_path)?;
    let existing = Lockfile::load(project_path)?;
    if locked && existing.is_none() {
        bail!("wally.lock is missing (run `evi lock` first)");
    }
    let existing_ids: BTreeSet<PackageId> = existing
        .as_ref()
        .map(|lockfile| lockfile.as_ids().collect())
        .unwrap_or_default();
    let existing_commits = Lock::load(&project_path.join(LOCK_FILE))?.git;
    if locked && !git_packages::is_locked(&git, &existing_commits) {
        bail!("{LOCK_FILE} is out of date with {MANIFEST_FILE_NAME} (run `evi lock` to update)");
    }

    let git = git_packages::load(git, &existing_commits)?;
    let commits = git_packages::commits(&git);
    let dependencies = Dependencies::new(manifest, git)?;
    let resolved = dependencies.resolve(&existing_ids)?;
    let resolved_lockfile = Lockfile::from_resolve(&resolved);

    if locked {
        let resolved_ids: BTreeSet<PackageId> = resolved_lockfile.as_ids().collect();
        if existing_ids != resolved_ids {
            bail!("wally.lock is out of date with {MANIFEST_FILE_NAME} (run `evi lock` to update)");
        }
    } else {
        save_commits(project_path, commits)?;
        resolved_lockfile.save(project_path)?;
    }
    dependencies.install(project_path, resolved)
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

    let (upgrade_urls, upgrade_names): (Vec<&String>, Vec<&String>) = upgrade_packages
        .iter()
        .partition(|package| git_packages::is_url(package));
    let specs: Vec<PackageSpec> = upgrade_names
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

    let git_dependencies = git_dependencies(project_path)?;
    let existing_commits = Lock::load(&project_path.join(LOCK_FILE))?.git;
    let mut commits_to_use = existing_commits.clone();
    if upgrade {
        commits_to_use.clear();
    }
    commits_to_use.retain(|git, _| {
        !upgrade_urls
            .iter()
            .any(|url| git_packages::same_url(git, url))
    });
    let mut git = git_packages::load(git_dependencies.clone(), &commits_to_use)?;
    // Only the packages themselves say what they are called.
    if !upgrade && !specs.is_empty() {
        for package in &git {
            if package_matches_specs(&package.manifest.package_id(), &specs) {
                git_packages::unlock(package, &mut commits_to_use);
            }
        }
        git = git_packages::load(git_dependencies, &commits_to_use)?;
    }

    let commits = git_packages::commits(&git);
    let resolved = Dependencies::new(manifest, git)?.resolve(&try_to_use)?;
    let new_lockfile = Lockfile::from_resolve(&resolved);
    let new_ids: BTreeSet<PackageId> = new_lockfile.as_ids().collect();

    if check {
        for (name, is_current) in [
            ("wally.lock", existing_ids == new_ids),
            (LOCK_FILE, existing_commits == commits),
        ] {
            if !is_current {
                bail!("{name} is out of date with {MANIFEST_FILE_NAME} (run `evi lock` to update)");
            }
        }
        tracing::info!("wally.lock is up to date");
        return Ok(());
    }

    save_commits(project_path, commits)?;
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
