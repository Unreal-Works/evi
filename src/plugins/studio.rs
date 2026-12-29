//! Packs the Studio side of the plugins for evi's Studio plugin, which has
//! src/EviPlugins.lua to run them.

use std::path::Path;

use anyhow::{Context, Result};
use librojo::memofs::Vfs;
use librojo::{
    InstanceContext, InstanceSnapshot, RojoTree, apply_patch_set, compute_patch_set,
    snapshot_from_vfs,
};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StudioPlugin {
    pub name: String,
    pub options: toml::Table,
    /// The plugin's folder, as Rojo would sync it.
    #[serde(with = "serde_bytes")]
    pub model: Vec<u8>,
}

#[derive(Debug, Deserialize)]
pub struct Request {
    /// The version that Studio has, or nothing.
    pub version: String,
}

#[derive(Debug, Serialize)]
pub struct Response<'a> {
    pub version: &'a str,
    pub plugins: &'a [StudioPlugin],
}

/// The folder as a model, without the server's side.
pub fn pack(name: &str, folder: &Path) -> Result<Vec<u8>> {
    let vfs = Vfs::new_default()?;
    vfs.set_watch_enabled(false);
    let folder = vfs
        .canonicalize(folder)
        .with_context(|| format!("failed to find {}", folder.display()))?;
    let mut snapshot = snapshot_from_vfs(&InstanceContext::default(), &vfs, &folder)?
        .with_context(|| format!("{} has nothing for Studio", folder.display()))?;
    snapshot.name = name.to_string().into();
    snapshot.children.retain(|child| child.name != "server");

    let mut tree = RojoTree::new(InstanceSnapshot::new());
    let patch = compute_patch_set(Some(snapshot), &tree, tree.get_root_id());
    apply_patch_set(&mut tree, patch);
    let dom = tree.into_inner();
    let mut model = Vec::new();
    rbx_binary::to_writer(&mut model, &dom, &[dom.root_ref()])?;
    Ok(model)
}
