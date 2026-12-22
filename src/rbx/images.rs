//! The icon of the game, and the pictures on its page and on Roblox's home page.
//!
//! evi.lock knows the uploads by the hash of their file, so a picture goes up
//! once, however often it is moved around. What evi didn't upload stays where it
//! is on the game's page, after the ones in evi.toml.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::json;

use super::api::{Client, Failure, GameInfo, NewAsset, Preview};
use super::items::Item;
use crate::assets;
use crate::config::{ThumbnailConfig, ThumbnailsConfig};
use crate::lock::{Fields, LOCK_FILE, Lock, Synced};

/// The one setting that a list of pictures has.
pub const FIELD: &str = "images";

/// Where pictures are shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usage {
    GamePage,
    HomePage,
}

impl Usage {
    pub const ALL: [Usage; 2] = [Usage::GamePage, Usage::HomePage];

    pub fn key(self) -> &'static str {
        match self {
            Usage::GamePage => "game_page",
            Usage::HomePage => "home_page",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Usage::GamePage => "on the game page",
            Usage::HomePage => "on the home page",
        }
    }

    /// Stands in for the ID that these don't have on Roblox.
    pub fn id(self) -> u64 {
        match self {
            Usage::GamePage => 1,
            Usage::HomePage => 2,
        }
    }

    /// The most pictures that Roblox shows there.
    fn limit(self) -> usize {
        match self {
            Usage::GamePage => 10,
            Usage::HomePage => 5,
        }
    }

    fn of(item: &Item) -> Self {
        match item.key == Usage::GamePage.key() {
            true => Usage::GamePage,
            false => Usage::HomePage,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    pub path: PathBuf,
    pub hash: String,
    /// The prepared picture.
    pub data: Vec<u8>,
    pub alt_text: Option<String>,
}

/// Read the pictures that evi.toml has for a place.
pub fn read(config: &ThumbnailsConfig, usage: Usage) -> Result<Vec<Image>> {
    let entries: Vec<(&Path, Option<&String>)> = match usage {
        Usage::GamePage => config
            .game_page
            .iter()
            .map(|thumbnail| match thumbnail {
                ThumbnailConfig::Path(path) => (path.as_path(), None),
                ThumbnailConfig::Described { image, alt_text } => (image.as_path(), Some(alt_text)),
            })
            .collect(),
        Usage::HomePage => config
            .home_page
            .iter()
            .map(|path| (path.as_path(), None))
            .collect(),
    };
    if entries.len() > usage.limit() {
        bail!(
            "{} has {} pictures, Roblox shows at most {}",
            usage.key(),
            entries.len(),
            usage.limit()
        );
    }
    let mut images: Vec<Image> = Vec::new();
    for (path, alt_text) in entries {
        let (hash, data) = assets::read_image(path)
            .with_context(|| format!("can't use the picture {}", path.display()))?;
        if images.iter().any(|image| image.hash == hash) {
            bail!("{} is in {} twice", path.display(), usage.key());
        }
        images.push(Image {
            path: path.to_path_buf(),
            hash,
            data,
            alt_text: alt_text.cloned(),
        });
    }
    Ok(images)
}

/// The pictures as text that is different when they are.
pub fn describe(images: &[Image]) -> String {
    let parts = images
        .iter()
        .map(|image| part(&image.hash, image.alt_text.as_deref()));
    parts.collect::<Vec<_>>().join(", ")
}

fn part(hash: &str, alt_text: Option<&str>) -> String {
    let hash = &hash[..16];
    match alt_text {
        Some(alt_text) => format!("{hash} ({alt_text})"),
        None => hash.to_string(),
    }
}

/// The pictures for people.
pub fn list(images: &[Image]) -> String {
    let names: Vec<String> = images
        .iter()
        .map(|image| super::path(&image.path))
        .collect();
    format!("in this order: {}", names.join(", "))
}

/// What Roblox shows now, in the same words as [`describe`].
pub async fn on_roblox(
    client: &Client,
    universe: u64,
    start: u64,
    item: &Item,
    lock: &Lock,
) -> Result<Synced, Failure> {
    let usage = Usage::of(item);
    let uploads = lock.images(universe, usage.key());
    let shown: Vec<(String, String)> = match usage {
        Usage::GamePage => {
            let previews = client.previews(start).await?;
            let others = others(&previews, &uploads).len();
            if others + item.images.len() > usage.limit() {
                return Err(Failure::Everything(format!(
                    "the game page would have {} pictures, and Roblox shows at most {}. {others} \
                     of them aren't in evi.toml, so remove some in the Creator Hub",
                    others + item.images.len(),
                    usage.limit()
                )));
            }
            previews
                .into_iter()
                .map(|preview| (preview.id.to_string(), preview.alt_text))
                .collect()
        }
        Usage::HomePage => {
            let set = client.home_page(universe).await?;
            let ids = set.map(|(_, ids)| ids).unwrap_or_default();
            ids.into_iter().map(|id| (id, String::new())).collect()
        }
    };

    let mut parts: Vec<Option<String>> = shown
        .iter()
        .map(|(id, alt_text)| {
            let (hash, _) = uploads.iter().find(|(_, other)| *other == id)?;
            let wanted = item.images.iter().find(|image| image.hash == *hash);
            // Without an alt text in evi.toml, any is fine.
            let alt_text = wanted
                .is_some_and(|image| image.alt_text.is_some())
                .then_some(alt_text.as_str());
            Some(part(hash, alt_text))
        })
        .collect();
    if usage == Usage::GamePage {
        while parts.last().is_some_and(Option::is_none) {
            parts.pop();
        }
    }
    let parts: Vec<String> = parts
        .into_iter()
        .map(|part| part.unwrap_or_else(|| "another".to_string()))
        .collect();
    Ok(Synced {
        id: usage.id(),
        fields: Fields::from([(FIELD.to_string(), parts.join(", ").as_str().into())]),
    })
}

/// Pictures and videos on the game page that evi didn't put there.
fn others(previews: &[Preview], uploads: &BTreeMap<String, String>) -> Vec<Preview> {
    let is_ours = |id: u64| uploads.values().any(|other| *other == id.to_string());
    previews
        .iter()
        .filter(|preview| !is_ours(preview.id))
        .cloned()
        .collect()
}

/// Upload what is missing and show the pictures. The outer error is about this
/// computer, the inner one about Roblox.
pub async fn update(
    client: &Client,
    universe: u64,
    item: &Item,
    lock: &mut Lock,
) -> Result<Result<(), Failure>> {
    let usage = Usage::of(item);
    let game = match client.game(universe).await {
        Ok(game) => game,
        Err(failure) => return Ok(Err(failure)),
    };
    let mut uploads = lock.images(universe, usage.key());
    for image in &item.images {
        if uploads.contains_key(&image.hash) {
            continue;
        }
        let name = super::path(Path::new(image.path.file_name().unwrap_or_default()));
        let uploaded = match usage {
            Usage::GamePage => upload(client, &game, &name, &image.data)
                .await
                .map(|id| id.to_string()),
            Usage::HomePage => client.upload_to_home_page(universe, &image.data).await,
        };
        let id = match uploaded {
            Ok(id) => id,
            Err(Failure::Request(status, message)) => {
                let message = format!("{name}: {message}");
                return Ok(Err(Failure::Request(status, message)));
            }
            Err(failure) => return Ok(Err(failure)),
        };
        lock.insert_image(universe, usage.key(), &image.hash, id.clone());
        lock.save(Path::new(LOCK_FILE))?;
        uploads.insert(image.hash.clone(), id);
    }
    Ok(show(client, universe, &game, item, &uploads).await)
}

async fn show(
    client: &Client,
    universe: u64,
    game: &GameInfo,
    item: &Item,
    uploads: &BTreeMap<String, String>,
) -> Result<(), Failure> {
    let ids: Vec<String> = item
        .images
        .iter()
        .map(|image| uploads[&image.hash].clone())
        .collect();
    if Usage::of(item) == Usage::HomePage {
        let set = client.home_page(universe).await?.map(|(id, _)| id);
        return client.set_home_page(universe, set.as_deref(), &ids).await;
    }

    let previews = client.previews(game.start).await?;
    let mut page = Vec::new();
    for (image, id) in item.images.iter().zip(&ids) {
        let now = previews
            .iter()
            .find(|preview| preview.id.to_string() == *id);
        let alt_text = match (&image.alt_text, now) {
            (Some(alt_text), _) => alt_text.clone(),
            (None, Some(now)) => now.alt_text.clone(),
            (None, None) => String::new(),
        };
        page.push((id.clone(), alt_text));
    }
    page.extend(
        others(&previews, uploads)
            .into_iter()
            .map(|preview| (preview.id.to_string(), preview.alt_text)),
    );
    let page: Vec<_> = page
        .into_iter()
        .map(|(id, alt_text)| {
            let mut preview = json!({ "asset": format!("assets/{id}") });
            if !alt_text.is_empty() {
                preview["altText"] = alt_text.into();
            }
            preview
        })
        .collect();
    client
        .update_start(game.start, "previews", page.into())
        .await
}

/// Upload a picture for the game itself. It belongs to whoever owns the game.
pub async fn upload(
    client: &Client,
    game: &GameInfo,
    name: &str,
    data: &[u8],
) -> Result<u64, Failure> {
    let creator = game.owner.ok_or_else(|| {
        Failure::Request(None, "Roblox doesn't say who owns the game".to_string())
    })?;
    let progress = client
        .create_asset(&NewAsset {
            name,
            kind: "Image",
            mime: "image/png",
            data,
            creator,
            is_open: true,
        })
        .await?;
    client.finish(progress).await
}
