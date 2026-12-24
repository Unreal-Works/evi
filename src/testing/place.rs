//! The place under test: a built place file paired with the source files that
//! Rojo made its scripts from.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use librojo::memofs::Vfs;
use librojo::{
    InstanceContext, InstanceSnapshot, Project, RojoTree, TreeHook, apply_patch_set,
    compute_patch_set, snapshot_from_vfs,
};
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{Instance, InstanceBuilder, WeakDom, ustr};
use serde::Deserialize;

/// A node of the sourcemap that Rojo writes for a project.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcemapNode {
    pub name: String,
    pub class_name: String,
    #[serde(default)]
    pub file_paths: Vec<PathBuf>,
    #[serde(default)]
    pub children: Vec<SourcemapNode>,
}

impl SourcemapNode {
    pub fn read(path: &Path) -> Result<Self> {
        let raw = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
        serde_json::from_slice(&raw).with_context(|| format!("failed to parse {}", path.display()))
    }
}

pub struct Place {
    pub dom: WeakDom,
    /// Source file of each script, relative to the working directory where
    /// possible and with forward slashes, as Jest's globs and evi's output
    /// expect.
    files: BTreeMap<String, Ref>,
}

impl Place {
    /// Read a place or model file.
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self::from_dom(read_dom(path)?))
    }

    /// Build a Rojo project directly into memory together with its script file
    /// paths, skipping intermediate place and sourcemap files on disk.
    pub fn build_in_memory(project: &Path, tree_hook: Option<TreeHook>) -> Result<Self> {
        let cwd = std::env::current_dir().context("failed to get working directory")?;
        let project_path = if project.is_absolute() {
            project.to_path_buf()
        } else {
            cwd.join(project)
        };
        let vfs = Vfs::new_default()?;
        vfs.set_watch_enabled(false);
        let start_path = vfs
            .canonicalize(&project_path)
            .with_context(|| format!("failed to locate {}", project.display()))?;
        let root_project = Project::load_initial_project(&vfs, &start_path)?;

        let mut tree = RojoTree::new(InstanceSnapshot::new());
        let root_id = tree.get_root_id();
        let instance_context =
            InstanceContext::with_emit_legacy_scripts(root_project.emit_legacy_scripts);
        let snapshot = snapshot_from_vfs(&instance_context, &vfs, &start_path)?;
        let patch_set = compute_patch_set(snapshot, &tree, root_id);
        apply_patch_set(&mut tree, patch_set);
        if let Some(hook) = tree_hook {
            let _ = hook(&mut tree);
        }

        let canonical_cwd = cwd.canonicalize().unwrap_or(cwd);
        let mut files = BTreeMap::new();
        collect_rojo_files(&tree, root_id, &canonical_cwd, &mut files);
        Ok(Self {
            dom: tree.into_inner(),
            files,
        })
    }

    pub fn from_dom(dom: WeakDom) -> Self {
        Self {
            dom,
            files: BTreeMap::new(),
        }
    }

    /// A place with an empty module for each path.
    #[cfg(test)]
    pub fn with_files(paths: &[&str]) -> Self {
        let mut place = Self::from_dom(WeakDom::new(InstanceBuilder::new("DataModel")));
        for path in paths {
            let root = place.dom.root_ref();
            let id = place
                .dom
                .insert(root, InstanceBuilder::new("ModuleScript").with_name(*path));
            place.files.insert(path.to_string(), id);
        }
        place
    }

    /// Pair the place's scripts with their source files. `sourcemap` has to
    /// include every instance, not only scripts, and hold absolute paths.
    pub fn attach_sourcemap(&mut self, sourcemap: &Path) -> Result<()> {
        let root = SourcemapNode::read(sourcemap)?;
        let cwd = std::env::current_dir().and_then(|dir| dir.canonicalize())?;
        let mut files = BTreeMap::new();
        pair(&self.dom, self.dom.root_ref(), &root, &cwd, &mut files);
        self.files = files;
        Ok(())
    }

    /// Scripts with a source file, by path.
    pub fn files(&self) -> impl Iterator<Item = (&str, Ref)> {
        self.files.iter().map(|(path, id)| (path.as_str(), *id))
    }

    pub fn file(&self, path: &str) -> Option<Ref> {
        self.files.get(path).copied()
    }

    /// Source files by the full name that Luau error messages use for them,
    /// such as `ReplicatedStorage.Shared.Hello`.
    pub fn files_by_full_name(&self) -> HashMap<String, String> {
        self.files()
            .map(|(path, id)| (self.full_name(id), path.to_string()))
            .collect()
    }

    pub fn get(&self, id: Ref) -> &Instance {
        self.dom
            .get_by_ref(id)
            .expect("instance belongs to this place")
    }

    pub fn full_name(&self, id: Ref) -> String {
        let mut names = Vec::new();
        let mut current = id;
        while current != self.dom.root_ref() && current.is_some() {
            let instance = self.get(current);
            names.push(instance.name.as_str());
            current = instance.parent();
        }
        names.reverse();
        names.join(".")
    }

    pub fn child(&self, parent: Ref, name: &str) -> Option<Ref> {
        self.get(parent)
            .children()
            .iter()
            .copied()
            .find(|child| self.get(*child).name == name)
    }

    /// Resolve a dotted path below the DataModel, such as
    /// `ReplicatedStorage.DevPackages.Jest`.
    pub fn find(&self, path: &str) -> Option<Ref> {
        path.split('.')
            .try_fold(self.dom.root_ref(), |parent, name| self.child(parent, name))
    }

    /// The service of a class, created when the project has none.
    pub fn service(&mut self, class: &str) -> Ref {
        let root = self.dom.root_ref();
        let found = self
            .get(root)
            .children()
            .iter()
            .copied()
            .find(|child| self.get(*child).class.as_str() == class);
        found.unwrap_or_else(|| {
            self.dom
                .insert(root, InstanceBuilder::new(class).with_name(class))
        })
    }

    pub fn set_property(&mut self, id: Ref, name: &str, value: impl Into<Variant>) {
        if let Some(instance) = self.dom.get_by_ref_mut(id) {
            instance.properties.insert(ustr(name), value.into());
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let file =
            File::create(path).with_context(|| format!("failed to create {}", path.display()))?;
        let roots = self.dom.root().children();
        rbx_binary::to_writer(BufWriter::new(file), &self.dom, roots)
            .with_context(|| format!("failed to write {}", path.display()))
    }
}

/// Read any Roblox place or model file by its extension.
pub fn read_dom(path: &Path) -> Result<WeakDom> {
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let open = || {
        File::open(path)
            .map(BufReader::new)
            .with_context(|| format!("failed to open {}", path.display()))
    };
    match extension.as_str() {
        "rbxl" | "rbxm" => rbx_binary::from_reader(open()?)
            .with_context(|| format!("failed to read {}", path.display())),
        "rbxlx" | "rbxmx" => rbx_xml::from_reader_default(open()?)
            .with_context(|| format!("failed to read {}", path.display())),
        _ => bail!(
            "{} is not a Roblox place or model file (.rbxl, .rbxlx, .rbxm or .rbxmx)",
            path.display()
        ),
    }
}

pub fn is_script_class(class: &str) -> bool {
    matches!(class, "ModuleScript" | "Script" | "LocalScript")
}

pub fn source(instance: &Instance) -> &str {
    match instance.properties.get(&ustr("Source")) {
        Some(Variant::String(source)) => source,
        _ => "",
    }
}

/// Walk the place and the sourcemap together. Both list the same instances in
/// the same order, so the nth child of a name and class in one is the nth in
/// the other, even among siblings that share a name.
fn pair(
    dom: &WeakDom,
    id: Ref,
    node: &SourcemapNode,
    cwd: &Path,
    files: &mut BTreeMap<String, Ref>,
) {
    let Some(instance) = dom.get_by_ref(id) else {
        return;
    };
    if is_script_class(&node.class_name)
        && let Some(path) = node.file_paths.iter().find(|path| is_luau(path))
    {
        files.insert(short_path(path, cwd), id);
    }

    let mut unpaired: HashMap<(&str, &str), std::collections::VecDeque<Ref>> = HashMap::new();
    for child in instance.children() {
        if let Some(child_instance) = dom.get_by_ref(*child) {
            unpaired
                .entry((&child_instance.name, child_instance.class.as_str()))
                .or_default()
                .push_back(*child);
        }
    }
    for child in &node.children {
        let key = (child.name.as_str(), child.class_name.as_str());
        if let Some(paired) = unpaired.get_mut(&key).and_then(|ids| ids.pop_front()) {
            pair(dom, paired, child, cwd, files);
        }
    }
}

fn collect_rojo_files(tree: &RojoTree, id: Ref, cwd: &Path, files: &mut BTreeMap<String, Ref>) {
    let Some(instance) = tree.get_instance(id) else {
        return;
    };
    if is_script_class(instance.class_name().as_str())
        && let Some(path) = instance
            .metadata()
            .relevant_paths
            .iter()
            .find(|path| is_luau(path) && path.is_file())
    {
        files.insert(short_path(path, cwd), id);
    }
    for &child in instance.children() {
        collect_rojo_files(tree, child, cwd, files);
    }
}

pub fn is_luau(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "luau" || extension == "lua")
}

/// A path relative to `cwd` when it lies below it, with forward slashes.
pub fn short_path(path: &Path, cwd: &Path) -> String {
    if let Ok(short) = path.strip_prefix(cwd) {
        let text = short.to_string_lossy();
        return if cfg!(windows) {
            text.replace('\\', "/")
        } else {
            text.into_owned()
        };
    }
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let short = canonical.strip_prefix(cwd).unwrap_or(&canonical);
    let text = short.to_string_lossy();
    if cfg!(windows) {
        text.trim_start_matches(r"\\?\").replace('\\', "/")
    } else {
        text.into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(
        name: &str,
        class: &str,
        file: Option<&str>,
        children: Vec<SourcemapNode>,
    ) -> SourcemapNode {
        SourcemapNode {
            name: name.to_string(),
            class_name: class.to_string(),
            file_paths: file.map(PathBuf::from).into_iter().collect(),
            children,
        }
    }

    #[test]
    fn pairs_siblings_that_share_a_name_in_order() {
        let module = |source: &str| {
            InstanceBuilder::new("ModuleScript")
                .with_name("Twin")
                .with_property("Source", source)
        };
        let dom = WeakDom::new(
            InstanceBuilder::new("DataModel").with_child(
                InstanceBuilder::new("ReplicatedStorage")
                    .with_name("ReplicatedStorage")
                    .with_child(module("first"))
                    .with_child(InstanceBuilder::new("Folder").with_name("Twin"))
                    .with_child(module("second")),
            ),
        );
        let map = node(
            "Game",
            "DataModel",
            Some("/p/default.project.json"),
            vec![node(
                "ReplicatedStorage",
                "ReplicatedStorage",
                None,
                vec![
                    node("Twin", "ModuleScript", Some("/p/src/a.luau"), vec![]),
                    node("Twin", "Folder", None, vec![]),
                    node("Twin", "ModuleScript", Some("/p/src/b.luau"), vec![]),
                ],
            )],
        );

        let mut files = BTreeMap::new();
        pair(&dom, dom.root_ref(), &map, Path::new("/p"), &mut files);
        let place = Place { dom, files };

        let sources: Vec<_> = place
            .files()
            .map(|(path, id)| (path, source(place.get(id))))
            .collect();
        assert_eq!(sources, [("src/a.luau", "first"), ("src/b.luau", "second")]);
        assert_eq!(
            place.full_name(place.file("src/b.luau").unwrap()),
            "ReplicatedStorage.Twin"
        );
    }
}
