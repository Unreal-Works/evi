//! The module that tells the game where the server is, for `require("@evi")`.

use anyhow::Result;
use librojo::{
    AppliedPatchSet, InstanceMetadata, InstanceSnapshot, PatchAdd, PatchSet, RojoTree,
    apply_patch_set,
};
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{HashMapExt as _, UstrMap, ustr};

/// Also in EviPlugins.lua of evi's Studio plugin.
const NAME: &str = "evi";
const SERVICE: &str = "ReplicatedStorage";
pub const SOURCE: &str = include_str!("evi.luau");

/// Where the module is in the game, for the alias.
pub fn alias_target() -> String {
    format!("@game/{SERVICE}/{NAME}")
}

/// Put the module into a place that doesn't have it yet.
pub fn add_to(tree: &mut RojoTree) -> Option<AppliedPatchSet> {
    if tree.root().class_name() != "DataModel" {
        return None;
    }
    let mut properties = UstrMap::new();
    properties.insert(ustr("Source"), Variant::String(SOURCE.to_string()));
    let module = InstanceSnapshot::new()
        .name(NAME)
        .class_name("ModuleScript")
        .properties(properties)
        .metadata(InstanceMetadata::new());

    let child = |parent: Ref, matches: &dyn Fn(&str, &str) -> bool| {
        tree.get_instance(parent)?
            .children()
            .iter()
            .filter_map(|&id| tree.get_instance(id))
            .find(|child| matches(child.name(), child.class_name().as_str()))
            .map(|child| child.id())
    };
    let root = tree.get_root_id();
    let add = match child(root, &|_, class| class == SERVICE) {
        Some(service) => {
            // Either the module, or something of the project's own.
            if child(service, &|name, _| name == NAME).is_some() {
                return None;
            }
            PatchAdd {
                parent_id: service,
                instance: module,
            }
        }
        None => PatchAdd {
            parent_id: root,
            instance: InstanceSnapshot::new()
                .name(SERVICE)
                .class_name(SERVICE)
                // Leave alone what the place has in there.
                .metadata(InstanceMetadata::new().ignore_unknown_instances(true))
                .children(vec![module]),
        },
    };
    let mut patch = PatchSet::new();
    patch.added_instances.push(add);
    let applied = apply_patch_set(tree, patch);
    (!applied.is_empty()).then_some(applied)
}

/// The module on disk, for the types of `@evi`.
pub fn types_file() -> Result<std::path::PathBuf> {
    let path = std::env::temp_dir()
        .join("evi-game-module")
        .join("evi.luau");
    crate::tools::luau_lsp::write_shared(&path, SOURCE)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use librojo::compute_patch_set;

    fn tree(root: InstanceSnapshot) -> RojoTree {
        let mut tree = RojoTree::new(InstanceSnapshot::new());
        let patch = compute_patch_set(Some(root), &tree, tree.get_root_id());
        apply_patch_set(&mut tree, patch);
        tree
    }

    fn instance(class: &str, name: &str, children: Vec<InstanceSnapshot>) -> InstanceSnapshot {
        InstanceSnapshot::new()
            .class_name(class)
            .name(name)
            .children(children)
    }

    /// Name and class of the only child, and whether Rojo leaves others next to it.
    fn only_child(tree: &RojoTree, parent: Ref) -> (Ref, String, bool) {
        let parent = tree.get_instance(parent).unwrap();
        let [child] = parent.children() else {
            panic!("{:?}", parent.children());
        };
        let instance = tree.get_instance(*child).unwrap();
        let name = format!("{} {}", instance.class_name(), instance.name());
        (*child, name, parent.metadata().ignore_unknown_instances)
    }

    #[test]
    fn the_module_is_added_once() {
        let mut tree = tree(instance(
            "DataModel",
            "game",
            vec![instance(SERVICE, SERVICE, vec![])],
        ));
        assert!(add_to(&mut tree).is_some());
        assert!(add_to(&mut tree).is_none());
        let (service, ..) = only_child(&tree, tree.get_root_id());
        let (_, module, _) = only_child(&tree, service);
        assert_eq!(module, "ModuleScript evi");
    }

    #[test]
    fn a_missing_service_is_added_without_owning_it() {
        let mut tree = tree(instance("DataModel", "game", vec![]));
        assert!(add_to(&mut tree).is_some());
        let (service, name, _) = only_child(&tree, tree.get_root_id());
        assert_eq!(name, "ReplicatedStorage ReplicatedStorage");
        let (_, module, keeps_others) = only_child(&tree, service);
        assert_eq!(module, "ModuleScript evi");
        assert!(keeps_others);
    }

    #[test]
    fn what_the_project_has_stays() {
        let own = instance(SERVICE, SERVICE, vec![instance("Folder", "evi", vec![])]);
        let mut place = tree(instance("DataModel", "game", vec![own]));
        assert!(add_to(&mut place).is_none());

        let mut model = tree(instance("Folder", "model", vec![]));
        assert!(add_to(&mut model).is_none());
    }
}
