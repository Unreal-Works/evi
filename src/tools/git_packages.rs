//! Packages from a Git repository, next to those from a Wally registry.
//!
//! Wally itself only knows registries. One kind of registry is a plain folder, which
//! Wally has for its own tests. evi fills such a folder with the packages from Git and
//! with everything from the real registries that could be needed. Wally then resolves,
//! installs and links all of them the way it always does.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::thread;

use anyhow::{Context, Result, anyhow, bail};
use git2::{
    Commit, Config, Cred, CredentialType, FetchOptions, FetchPrune, ObjectType, Oid,
    RemoteCallbacks, Repository, Tree,
};
use libwally::manifest::{MANIFEST_FILE_NAME, Manifest};
use libwally::package_contents::PackageContents;
use libwally::package_id::PackageId;
use libwally::package_req::PackageReq;
use libwally::package_source::{
    PackageSource, PackageSourceId, PackageSourceMap, PackageSourceProvider, TestRegistry,
};
use libwally::resolution::Resolve;
use serde::Deserialize;
use tempfile::TempDir;

use crate::launch;
use crate::lock::GitCommits;
use crate::tools::wally::DependencySection;

/// What a dependency without a `rev` follows, the default branch.
const DEFAULT_REV: &str = "HEAD";
/// Where the default branch of a repository is kept in evi's copy of it.
const DEFAULT_REF: &str = "refs/evi/default";
const PROJECT_FILES: [&str; 2] = ["default.project.json", "default.project.jsonc"];
const SYMLINK: i32 = 0o120000;

/// A package as wally.toml has it: `{ git = "https://...", rev = "v1.0.0" }`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Source {
    pub git: String,
    /// A tag, a branch or a commit.
    pub rev: Option<String>,
    /// The folder of the package in the repository.
    pub path: Option<String>,
}

impl Source {
    fn rev(&self) -> &str {
        self.rev.as_deref().unwrap_or(DEFAULT_REV)
    }

    fn locked<'a>(&self, commits: &'a GitCommits) -> Option<&'a str> {
        commits.get(&self.git)?.get(self.rev()).map(String::as_str)
    }
}

#[derive(Debug, Clone)]
pub struct Dependency {
    pub alias: String,
    pub section: DependencySection,
    pub source: Source,
}

/// Whether an argument is the URL of a repository instead of the name of a package.
pub fn is_url(package: &str) -> bool {
    package.contains(':')
}

pub fn same_url(a: &str, b: &str) -> bool {
    let plain = |url: &str| {
        let url = url.trim_end_matches('/');
        url.strip_suffix(".git").unwrap_or(url).to_string()
    };
    plain(a) == plain(b)
}

/// The dependencies on Git repositories in the text of a wally.toml.
pub fn read(manifest: &str) -> Result<Vec<Dependency>> {
    let manifest: toml::Table = toml::from_str(manifest)
        .with_context(|| format!("failed to parse {MANIFEST_FILE_NAME}"))?;
    let mut dependencies = Vec::new();
    for section in DependencySection::ALL {
        let name = section.git_table_name();
        let Some(table) = manifest.get(name) else {
            continue;
        };
        let sources: BTreeMap<String, Source> = table
            .clone()
            .try_into()
            .with_context(|| format!("invalid [{name}] in {MANIFEST_FILE_NAME}"))?;
        for (alias, source) in sources {
            let registry = section.table_name();
            if manifest
                .get(registry)
                .is_some_and(|table| table.get(&alias).is_some())
            {
                bail!("\"{alias}\" is in both [{registry}] and [{name}], keep only one of them");
            }
            dependencies.push(Dependency {
                alias,
                section,
                source,
            });
        }
    }
    Ok(dependencies)
}

/// Whether the locked commits are those of exactly these dependencies.
pub fn is_locked(dependencies: &[Dependency], commits: &GitCommits) -> bool {
    let wanted: BTreeSet<(&str, &str)> = dependencies
        .iter()
        .map(|dependency| (dependency.source.git.as_str(), dependency.source.rev()))
        .collect();
    let locked = commits
        .iter()
        .flat_map(|(url, revs)| revs.keys().map(move |rev| (url.as_str(), rev.as_str())))
        .collect();
    wanted == locked
}

/// A dependency at one commit.
pub struct Package {
    dependency: Dependency,
    pub manifest: Manifest,
    commit: Oid,
    /// The folder of the package in that commit.
    tree: Oid,
    /// evi's copy of the repository.
    repository: PathBuf,
}

/// Find the packages at their locked commits. Those without one get the newest.
pub fn load(dependencies: Vec<Dependency>, locked: &GitCommits) -> Result<Vec<Package>> {
    let mut fetched = HashSet::new();
    dependencies
        .into_iter()
        .map(|dependency| {
            let url = dependency.source.git.clone();
            let commit = dependency.source.locked(locked).map(str::to_string);
            Package::load(dependency, commit.as_deref(), &mut fetched)
                .with_context(|| format!("failed to get the package from {url}"))
        })
        .collect()
}

/// The commits to lock for these packages.
pub fn commits(packages: &[Package]) -> GitCommits {
    let mut commits = GitCommits::new();
    for package in packages {
        let source = &package.dependency.source;
        commits
            .entry(source.git.clone())
            .or_default()
            .insert(source.rev().to_string(), package.commit.to_string());
    }
    commits
}

/// Forget the commit that a package is locked to.
pub fn unlock(package: &Package, commits: &mut GitCommits) {
    let source = &package.dependency.source;
    if let Some(revs) = commits.get_mut(&source.git) {
        revs.remove(source.rev());
    }
}

impl Package {
    fn load(
        dependency: Dependency,
        locked: Option<&str>,
        fetched: &mut HashSet<String>,
    ) -> Result<Self> {
        let source = &dependency.source;
        let path = repository_path(&source.git);
        let repository = Repository::open_bare(&path)
            .or_else(|_| Repository::init_bare(&path))
            .with_context(|| format!("failed to open {}", path.display()))?;

        // A commit never changes, so one that is there already needs no network.
        let exact = locked.or(source.rev.as_deref()).and_then(full_commit_id);
        let commit = match exact {
            Some(id) => find_commit(&repository, &source.git, id, fetched)?,
            None => {
                if fetched.insert(source.git.clone()) {
                    fetch_all(&repository, &source.git)?;
                }
                find_rev(&repository, source.rev.as_deref())?
            }
        };

        let mut tree = commit.tree()?;
        if let Some(folder) = &source.path {
            tree = find_folder(&repository, &tree, folder)?;
        }
        let manifest = match read_file(&repository, &tree, MANIFEST_FILE_NAME)? {
            Some(contents) => own_manifest(&contents)?,
            None => made_up_manifest(&repository, &tree, source)?,
        };
        let (commit, tree) = (commit.id(), tree.id());
        Ok(Self {
            dependency,
            manifest,
            commit,
            tree,
            repository: path,
        })
    }

    /// The package as a registry would have it.
    fn pack(&self) -> Result<PackageContents> {
        let dir = tempfile::tempdir()?;
        let repository = Repository::open_bare(&self.repository)?;
        write_folder(&repository, &repository.find_tree(self.tree)?, dir.path())?;

        let mut manifest = self.manifest.clone();
        if manifest.package.include.is_empty() {
            // Else, Wally leaves out what the .gitignore of the game names.
            manifest.package.include = vec![MANIFEST_FILE_NAME.to_string()];
        }
        fs::write(
            dir.path().join(MANIFEST_FILE_NAME),
            toml::to_string(&manifest)?,
        )?;
        rename_project(dir.path(), manifest.package.name.name())?;
        PackageContents::pack_from_path(dir.path())
    }
}

fn repository_path(url: &str) -> PathBuf {
    let name = blake3_legacy::hash(url.as_bytes()).to_hex();
    launch::cache_dir().join("git").join(&name[..32])
}

fn full_commit_id(rev: &str) -> Option<Oid> {
    (rev.len() == 40).then(|| Oid::from_str(rev).ok()).flatten()
}

fn fetch_all(repository: &Repository, url: &str) -> Result<()> {
    tracing::info!("Fetching {url}");
    let default = format!("+HEAD:{DEFAULT_REF}");
    fetch(
        repository,
        url,
        &[
            "+refs/heads/*:refs/heads/*",
            "+refs/tags/*:refs/tags/*",
            &default,
        ],
    )
    .with_context(|| format!("failed to fetch {url}"))
}

fn fetch(repository: &Repository, url: &str, refs: &[&str]) -> Result<(), git2::Error> {
    let mut callbacks = RemoteCallbacks::new();
    let mut tried = CredentialType::empty();
    callbacks.credentials(move |url, username, allowed| {
        // Git asks again after a failure, so each of them gets one chance.
        let kind = [
            CredentialType::USERNAME,
            CredentialType::SSH_KEY,
            CredentialType::USER_PASS_PLAINTEXT,
            CredentialType::DEFAULT,
        ]
        .into_iter()
        .find(|kind| allowed.contains(*kind) && !tried.contains(*kind))
        .ok_or_else(|| git2::Error::from_str("your Git credentials don't give access"))?;
        tried |= kind;
        if kind == CredentialType::USERNAME {
            Cred::username("git")
        } else if kind == CredentialType::SSH_KEY {
            Cred::ssh_key_from_agent(username.unwrap_or("git"))
        } else if kind == CredentialType::USER_PASS_PLAINTEXT {
            Cred::credential_helper(&Config::open_default()?, url, username)
        } else {
            Cred::default()
        }
    });
    let mut options = FetchOptions::new();
    options.remote_callbacks(callbacks).prune(FetchPrune::On);
    repository
        .remote_anonymous(url)?
        .fetch(refs, Some(&mut options), None)
}

fn find_commit<'a>(
    repository: &'a Repository,
    url: &str,
    id: Oid,
    fetched: &mut HashSet<String>,
) -> Result<Commit<'a>> {
    if let Ok(commit) = repository.find_commit(id) {
        return Ok(commit);
    }
    if fetched.insert(url.to_string()) {
        fetch_all(repository, url)?;
    }
    if repository.find_commit(id).is_err() {
        // No branch has it anymore. Some hosts, such as GitHub, still do.
        let kept = format!("+{id}:refs/evi/{id}");
        if let Err(err) = fetch(repository, url, &[&kept]) {
            tracing::debug!("failed to fetch {id} on its own: {err}");
        }
    }
    repository.find_commit(id).map_err(|_| {
        anyhow!("commit {id} is not there anymore, `evi lock -U` moves on to a newer one")
    })
}

/// The commit of a tag, a branch or the start of a commit's ID.
fn find_rev<'a>(repository: &'a Repository, rev: Option<&str>) -> Result<Commit<'a>> {
    let Some(rev) = rev else {
        return repository
            .find_reference(DEFAULT_REF)
            .and_then(|default| default.peel_to_commit())
            .context("the repository has no commits");
    };
    for name in [format!("refs/tags/{rev}"), format!("refs/heads/{rev}")] {
        if let Ok(reference) = repository.find_reference(&name) {
            return Ok(reference.peel_to_commit()?);
        }
    }
    if rev.len() >= 7
        && rev.bytes().all(|byte| byte.is_ascii_hexdigit())
        && let Ok(object) = repository.revparse_single(rev)
    {
        return Ok(object.peel_to_commit()?);
    }
    bail!("there is no tag, branch or commit \"{rev}\"")
}

fn find_folder<'a>(repository: &'a Repository, tree: &Tree, folder: &str) -> Result<Tree<'a>> {
    let path: PathBuf = Path::new(folder)
        .components()
        .filter(|part| !matches!(part, Component::CurDir))
        .collect();
    if path.as_os_str().is_empty() {
        return Ok(repository.find_tree(tree.id())?);
    }
    tree.get_path(&path)
        .ok()
        .and_then(|entry| repository.find_tree(entry.id()).ok())
        .with_context(|| format!("there is no folder \"{folder}\""))
}

fn read_file(repository: &Repository, tree: &Tree, name: &str) -> Result<Option<Vec<u8>>> {
    let Some(entry) = tree.get_name(name) else {
        return Ok(None);
    };
    let blob = repository
        .find_blob(entry.id())
        .with_context(|| format!("{name} is not a file"))?;
    Ok(Some(blob.content().to_vec()))
}

fn own_manifest(contents: &[u8]) -> Result<Manifest> {
    let manifest = Manifest::from_slice(contents)
        .with_context(|| format!("invalid {MANIFEST_FILE_NAME} in the repository"))?;
    let nested = read(&String::from_utf8_lossy(contents))?;
    if let Some(dependency) = nested
        .iter()
        .find(|dependency| dependency.section != DependencySection::Dev)
    {
        bail!(
            "it needs {} from Git too, which evi doesn't support yet",
            dependency.source.git
        );
    }
    Ok(manifest)
}

/// A manifest for a package that isn't made for Wally.
fn made_up_manifest(repository: &Repository, tree: &Tree, source: &Source) -> Result<Manifest> {
    let mut project = None;
    for name in PROJECT_FILES {
        if project.is_none()
            && let Some(contents) = read_file(repository, tree, name)?
        {
            project = Some(parse_project(&String::from_utf8_lossy(&contents))?);
        }
    }
    let hint = "set `path` to the folder of the package";
    match project {
        Some(project) if project["tree"]["$className"] == "DataModel" => {
            bail!("its default.project.json is a whole game, {hint}")
        }
        None if ["init.luau", "init.lua"]
            .iter()
            .all(|name| tree.get_name(name).is_none()) =>
        {
            bail!("it has no {MANIFEST_FILE_NAME}, default.project.json or init.luau, {hint}")
        }
        _ => {}
    }
    let (scope, name) = made_up_name(source);
    Manifest::from_slice(
        format!(
            "[package]\nname = \"{scope}/{name}\"\nversion = \"0.0.0\"\n\
             registry = \"\"\nrealm = \"shared\"\n"
        )
        .as_bytes(),
    )
}

/// A name as Wally allows it, if anything is left of it then.
pub fn clean_name(name: &str) -> Option<String> {
    let name: String = name
        .chars()
        .map(|c| match c.to_ascii_lowercase() {
            c if c.is_ascii_alphanumeric() => c,
            _ => '-',
        })
        .take(64)
        .collect();
    Some(name.trim_matches('-').to_string()).filter(|name| !name.is_empty())
}

/// The owner and the repository, or the folder in it, as Wally allows them.
fn made_up_name(source: &Source) -> (String, String) {
    let url = source.git.trim_end_matches('/');
    let mut parts = url
        .strip_suffix(".git")
        .unwrap_or(url)
        .rsplit(['/', ':'])
        .filter_map(clean_name);
    let repository = parts.next();
    let owner = parts.next();
    // Many packages are in a folder that says nothing about them.
    let folder = source
        .path
        .as_deref()
        .unwrap_or_default()
        .rsplit('/')
        .filter(|part| !matches!(*part, "src" | "lib"))
        .find_map(clean_name);
    (
        owner.unwrap_or_else(|| "git".to_string()),
        folder
            .or(repository)
            .unwrap_or_else(|| "package".to_string()),
    )
}

fn parse_project(text: &str) -> Result<serde_json::Value> {
    jsonc_parser::parse_to_serde_value(text, &Default::default())
        .ok()
        .flatten()
        .context("invalid default.project.json in the repository")
}

/// A link looks for the module under the name of the package, but Rojo gives it the
/// name in its project file.
fn rename_project(dir: &Path, name: &str) -> Result<()> {
    let Some(path) = PROJECT_FILES
        .map(|file| dir.join(file))
        .into_iter()
        .find(|path| path.is_file())
    else {
        return Ok(());
    };
    let mut project = parse_project(&fs::read_to_string(&path)?)?;
    project
        .as_object_mut()
        .context("invalid default.project.json in the repository")?
        .insert("name".to_string(), name.into());
    fs::remove_file(&path)?;
    fs::write(dir.join(PROJECT_FILES[0]), project.to_string())?;
    Ok(())
}

fn write_folder(repository: &Repository, tree: &Tree, dir: &Path) -> Result<()> {
    for entry in tree {
        let name = entry.name().context("a file has a name that isn't UTF-8")?;
        // Git doesn't make such names, but someone could.
        let mut parts = Path::new(name).components();
        if !matches!(
            (parts.next(), parts.next()),
            (Some(Component::Normal(_)), None)
        ) {
            bail!("a file has the name \"{name}\"");
        }
        let path = dir.join(name);
        match entry.kind() {
            Some(ObjectType::Tree) => {
                fs::create_dir(&path)?;
                write_folder(repository, &repository.find_tree(entry.id())?, &path)?;
            }
            Some(ObjectType::Blob) if entry.filemode() != SYMLINK => {
                fs::write(&path, repository.find_blob(entry.id())?.content())?;
            }
            Some(ObjectType::Commit) => tracing::warn!("left out the submodule \"{name}\""),
            _ => tracing::warn!("left out the link \"{name}\""),
        }
    }
    Ok(())
}

/// Where a package in the folder comes from.
enum Origin {
    Git(Box<Package>),
    Registry(PackageSourceId),
}

/// The folder that Wally sees as its registry.
pub struct Mirror {
    dir: TempDir,
    registries: PackageSourceMap,
    origins: BTreeMap<PackageId, Origin>,
}

impl Mirror {
    /// Also makes the packages dependencies of `manifest`, which is that of the game.
    pub fn new(
        manifest: &mut Manifest,
        packages: Vec<Package>,
        registries: PackageSourceMap,
    ) -> Result<Self> {
        let mut origins = BTreeMap::new();
        let mut index: BTreeMap<PackageId, Manifest> = BTreeMap::new();
        for package in packages {
            let id = package.manifest.package_id();
            let requirement = format!("{}@={}", id.name(), id.version()).parse()?;
            let dependencies = match package.dependency.section {
                DependencySection::Dependencies => &mut manifest.dependencies,
                DependencySection::Dev => &mut manifest.dev_dependencies,
                DependencySection::Server => &mut manifest.server_dependencies,
            };
            dependencies.insert(package.dependency.alias.clone(), requirement);
            if let Some(Origin::Git(other)) = origins.get(&id)
                && other.tree != package.tree
            {
                bail!(
                    "\"{}\" and \"{}\" are different packages, but both call themselves {id}",
                    other.dependency.alias,
                    package.dependency.alias
                );
            }
            index.insert(id.clone(), package.manifest.clone());
            origins.insert(id, Origin::Git(Box::new(package)));
        }

        let from_git: Vec<PackageId> = origins.keys().cloned().collect();
        let mut queue: VecDeque<PackageReq> = manifest
            .dev_dependencies
            .values()
            .cloned()
            .chain(index.values().chain([&*manifest]).flat_map(requirements))
            .collect();
        let mut seen = HashSet::new();
        while let Some(requirement) = queue.pop_front() {
            // A package from Git replaces the one from the registry.
            if !seen.insert(requirement.to_string())
                || from_git.iter().any(|id| requirement.matches_id(id))
            {
                continue;
            }
            // Wally has an error for a package that is nowhere, if it does need it.
            let Some((registry, versions)) = query(&registries, &requirement) else {
                continue;
            };
            for version in versions {
                let id = version.package_id();
                if let Entry::Vacant(entry) = index.entry(id) {
                    queue.extend(requirements(&version));
                    origins.insert(entry.key().clone(), Origin::Registry(registry.clone()));
                    entry.insert(version);
                }
            }
        }

        let dir = tempfile::tempdir()?;
        for (id, manifest) in &index {
            let scope = dir.path().join("index").join(id.name().scope());
            fs::create_dir_all(&scope)?;
            let mut versions = fs::File::options()
                .create(true)
                .append(true)
                .open(scope.join(id.name().name()))?;
            writeln!(versions, "{}", serde_json::to_string(manifest)?)?;
        }
        Ok(Self {
            dir,
            registries,
            origins,
        })
    }

    pub fn sources(&self) -> PackageSourceMap {
        PackageSourceMap::new(Box::new(PackageSource::TestRegistry(TestRegistry::new(
            self.dir.path(),
        ))))
    }

    /// Get the contents of all packages that will be installed.
    pub fn download(&self, resolved: &Resolve) -> Result<()> {
        thread::scope(|scope| {
            let downloads: Vec<_> = resolved
                .activated
                .iter()
                // The game itself has none.
                .filter_map(|id| Some((id, self.origins.get(id)?)))
                .map(|(id, origin)| scope.spawn(move || self.download_one(id, origin)))
                .collect();
            downloads.into_iter().try_for_each(|download| {
                download
                    .join()
                    .map_err(|_| anyhow!("a download panicked"))?
            })
        })
    }

    fn download_one(&self, id: &PackageId, origin: &Origin) -> Result<()> {
        let contents = match origin {
            Origin::Git(package) => package.pack(),
            Origin::Registry(registry) => self
                .registries
                .get(registry)
                .context("the registry is gone")?
                .download_package(id),
        }
        .with_context(|| format!("failed to download {id}"))?;
        let dir = self
            .dir
            .path()
            .join("contents")
            .join(id.name().scope())
            .join(id.name().name());
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(format!("{}.zip", id.version())), contents.data())?;
        Ok(())
    }
}

/// What a package needs to be used.
fn requirements(manifest: &Manifest) -> Vec<PackageReq> {
    manifest
        .dependencies
        .values()
        .chain(manifest.server_dependencies.values())
        .cloned()
        .collect()
}

/// Like Wally, only ask the first registry that has the package.
fn query(
    registries: &PackageSourceMap,
    requirement: &PackageReq,
) -> Option<(PackageSourceId, Vec<Manifest>)> {
    registries.source_order().iter().find_map(|id| {
        let versions = registries.get(id)?.query(requirement).ok()?;
        Some((id.clone(), versions))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(git: &str, path: Option<&str>) -> Source {
        Source {
            git: git.to_string(),
            rev: None,
            path: path.map(str::to_string),
        }
    }

    #[test]
    fn reads_every_section() {
        let dependencies = read(
            "[package]\nname = \"a/b\"\n\n[dependencies]\nOther = \"a/other@1\"\n\n\
             [git-dependencies]\nThing = { git = \"https://x.com/a/thing\", rev = \"v1\" }\n\n\
             [git-dev-dependencies]\nOther = { git = \"https://x.com/a/b\", path = \"other\" }\n",
        )
        .unwrap();
        let found: Vec<_> = dependencies
            .iter()
            .map(|dependency| (dependency.alias.as_str(), dependency.section))
            .collect();
        assert_eq!(
            found,
            [
                ("Thing", DependencySection::Dependencies),
                ("Other", DependencySection::Dev)
            ]
        );
    }

    #[test]
    fn explains_what_is_wrong() {
        let error = |manifest: &str| format!("{:#}", read(manifest).unwrap_err());
        let twice = error(
            "[dependencies]\nA = \"a/a@1\"\n[git-dependencies]\nA = { git = \"https://x.com/a\" }\n",
        );
        assert!(twice.contains("both [dependencies] and [git-dependencies]"));
        let typo = error("[git-dependencies]\nA = { git = \"https://x.com/a\", tag = \"v1\" }\n");
        assert!(typo.contains("[git-dependencies]") && typo.contains("tag"));
    }

    #[test]
    fn makes_up_names_that_wally_allows() {
        for (git, path, scope, name) in [
            (
                "https://github.com/Some_One/My.Lib",
                None,
                "some-one",
                "my-lib",
            ),
            ("https://github.com/a/b.git/", None, "a", "b"),
            ("git@github.com:a/b.git", None, "a", "b"),
            ("https://github.com/a/b", Some("src"), "a", "b"),
            (
                "https://github.com/a/b",
                Some("packages/Signal/src/"),
                "a",
                "signal",
            ),
        ] {
            assert_eq!(
                made_up_name(&source(git, path)),
                (scope.to_string(), name.to_string()),
                "{git}"
            );
        }
    }

    #[test]
    fn tells_urls_from_names() {
        assert!(is_url("https://github.com/a/b"));
        assert!(is_url("git@github.com:a/b.git"));
        assert!(!is_url("evaera/promise@^4.0.0"));
        assert!(same_url("https://x.com/a/b.git", "https://x.com/a/b/"));
        assert!(!same_url("https://x.com/a/b", "https://x.com/a/c"));
    }
}
