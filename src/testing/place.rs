//! The place under test: a built place file paired with the source files that
//! Rojo made its scripts from.

use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{Instance, InstanceBuilder, WeakDom, ustr};
use serde::{Deserialize, Serialize};

/// A node of the sourcemap that Rojo writes for a project.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourcemapNode {
    pub name: String,
    pub class_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_paths: Vec<PathBuf>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<SourcemapNode>,
}

impl SourcemapNode {
    pub fn read(path: &Path) -> Result<Self> {
        let raw = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
        serde_json::from_slice(&raw).with_context(|| format!("failed to parse {}", path.display()))
    }

    /// Whether `matches` holds for this node or any below it.
    pub fn any(&self, matches: &impl Fn(&Self) -> bool) -> bool {
        matches(self) || self.children.iter().any(|child| child.any(matches))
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

    pub fn from_dom(dom: WeakDom) -> Self {
        Self {
            dom,
            files: BTreeMap::new(),
        }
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

fn is_luau(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "luau" || extension == "lua")
}

/// A path relative to `cwd` when it lies below it, with forward slashes.
pub fn short_path(path: &Path, cwd: &Path) -> String {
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
