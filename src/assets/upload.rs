//! Which files are missing on Roblox, in the form that they are uploaded in.

use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Result, bail};
use asphalt::asset::AssetType;

use super::scan::AssetFile;
use super::{Assets, content, list_lines};
use crate::config::EviConfig;
use crate::parallel;

/// Roblox's limit for one file. Videos have their own, much higher one.
const MAX_SIZE: usize = 20 * 1024 * 1024;

/// A file that has to be uploaded.
#[derive(Debug, Clone)]
pub struct Upload {
    pub path: PathBuf,
    /// How many more files have the same contents. They share the ID.
    pub copies: usize,
    pub hash: String,
    /// The prepared file.
    pub data: Vec<u8>,
    pub kind: AssetType,
    /// Someone else's asset has the same contents, such as `user:7`.
    pub owned_by: Option<String>,
}

impl Upload {
    pub fn kind_name(&self) -> &'static str {
        match self.kind {
            AssetType::Model(_) => "model",
            AssetType::Animation => "animation",
            AssetType::Image(_) => "image",
            AssetType::Audio(_) => "sound",
            AssetType::Video(_) => "video",
        }
    }

    pub fn is_sound(&self) -> bool {
        matches!(self.kind, AssetType::Audio(_))
    }
}

/// What a project has, next to what is on Roblox.
pub struct Status {
    /// How many files the project has.
    pub files: usize,
    pub uploads: Vec<Upload>,
}

/// Compare the files with evi.lock. Fails when a file can't be uploaded at all,
/// so that nothing is uploaded before every file is fine.
pub fn status(config: &EviConfig) -> Result<Status> {
    let Some(assets) = Assets::load(config)? else {
        return Ok(Status {
            files: 0,
            uploads: Vec::new(),
        });
    };

    let mut missing: Vec<(&AssetFile, bool, usize)> = Vec::new();
    let mut by_hash: HashMap<&str, usize> = HashMap::new();
    for input in &assets.inputs {
        let bleed = assets.bleed(input);
        for file in input.files.iter().filter(|file| assets.id(file).is_none()) {
            match by_hash.get(file.hash.as_str()) {
                Some(&index) => missing[index].2 += 1,
                None => {
                    by_hash.insert(&file.hash, missing.len());
                    missing.push((file, bleed, 0));
                }
            }
        }
    }

    let fonts = content::fonts_for(missing.iter().map(|(file, _, _)| *file));
    let prepared = parallel::map(&missing, |(file, bleed, _)| {
        let asset = content::prepare(file, *bleed, &fonts)?;
        if asset.data.len() > MAX_SIZE && !matches!(asset.ty, AssetType::Video(_)) {
            bail!("it is larger than 20 MB, which is Roblox's limit");
        }
        Ok(asset)
    });

    let mut uploads = Vec::new();
    let mut problems = Vec::new();
    for ((file, _, copies), asset) in missing.iter().zip(prepared) {
        match asset {
            Ok(asset) => uploads.push(Upload {
                path: file.path.clone(),
                copies: *copies,
                hash: file.hash.clone(),
                data: asset.data.to_vec(),
                kind: asset.ty,
                owned_by: assets.lock.other_owner(config.rbx.creator, &file.hash),
            }),
            Err(err) => problems.push(format!("  {}: {err:#}", file.path.display())),
        }
    }
    if !problems.is_empty() {
        bail!("some assets can't be uploaded:\n{}", list_lines(problems));
    }
    Ok(Status {
        files: assets.inputs.iter().map(|input| input.files.len()).sum(),
        uploads,
    })
}
