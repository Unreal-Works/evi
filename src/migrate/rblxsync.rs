//! rblxsync's settings, and the IDs of passes, products, and badges.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_yaml::Value;
use sha2::{Digest, Sha256};
use toml_edit::{Array, DocumentMut, InlineTable, Item, Table, value};

use super::{Moved, settings_and, slashes};
use crate::assets;
use crate::config::{Creator, CreatorType};
use crate::lock::{Field, Fields, Lock, Synced};

pub const RBLXSYNC_CONFIG: &str = "rblxsync.yml";

#[derive(Deserialize)]
struct Config {
    #[serde(default = "default_assets_dir")]
    assets_dir: PathBuf,
    universe: Universe,
    creator: Option<Value>,
    #[serde(default)]
    environments: BTreeMap<String, Environment>,
    #[serde(default)]
    game_passes: Vec<Entry>,
    #[serde(default)]
    developer_products: Vec<Entry>,
    #[serde(default)]
    badges: Vec<Entry>,
    #[serde(default)]
    places: Vec<Place>,
    #[serde(default)]
    thumbnails: Thumbnails,
    badge_payment_source: Option<String>,
    output_path: Option<PathBuf>,
}

fn default_assets_dir() -> PathBuf {
    "assets".into()
}

#[derive(Deserialize)]
struct Universe {
    id: u64,
    /// `null` in an environment leaves the setting alone there.
    #[serde(flatten)]
    settings: BTreeMap<String, Value>,
}

#[derive(Deserialize)]
struct Environment {
    universe: Universe,
    name_prefix: Option<String>,
    output_path: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Thumbnails {
    game_page: Vec<Thumbnail>,
    home_page: Vec<Thumbnail>,
}

#[derive(Deserialize)]
struct Thumbnail {
    image: PathBuf,
    alt_text: Option<String>,
}

#[derive(Deserialize)]
struct Place {
    name: Option<String>,
    place_id: Option<u64>,
    #[serde(default)]
    ids: BTreeMap<String, u64>,
    description: Option<String>,
    server_size: Option<u64>,
    file_path: Option<PathBuf>,
    #[serde(default)]
    publish: bool,
    #[serde(default)]
    create: bool,
}

/// A pass, product, or badge.
#[derive(Deserialize)]
struct Entry {
    name: String,
    id: Option<u64>,
    /// IDs in the environments.
    #[serde(default)]
    ids: BTreeMap<String, u64>,
    description: Option<String>,
    price: Option<u64>,
    is_for_sale: Option<bool>,
    is_enabled: Option<bool>,
    icon: Option<PathBuf>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct LockFile {
    game_passes: BTreeMap<u64, LockEntry>,
    developer_products: BTreeMap<u64, LockEntry>,
    badges: BTreeMap<u64, LockEntry>,
    thumbnails: Uploads,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Uploads {
    icon: Option<Upload>,
    game_page: Vec<Upload>,
    home_page: Vec<Upload>,
}

#[derive(Deserialize)]
struct Upload {
    /// A number or text.
    id: Value,
    /// SHA-256 of the file.
    hash: String,
}

#[derive(Deserialize)]
struct LockEntry {
    name: String,
    description: Option<String>,
    price: Option<u64>,
    is_for_sale: Option<bool>,
    is_enabled: Option<bool>,
    /// SHA-256 of the file.
    icon_hash: Option<String>,
}

impl LockFile {
    fn load(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        serde_yaml::from_str(&raw).with_context(|| format!("failed to parse {}", path.display()))
    }
}

/// Move what `rblxsync.yml` and its lockfiles have to evi's files.
pub fn migrate(document: &mut DocumentMut, lock: &mut Lock) -> Result<Moved> {
    let raw = fs::read_to_string(RBLXSYNC_CONFIG)
        .with_context(|| format!("failed to read {RBLXSYNC_CONFIG}"))?;
    let config: Config =
        serde_yaml::from_str(&raw).with_context(|| format!("failed to parse {RBLXSYNC_CONFIG}"))?;

    // Every copy of the game has a lockfile of its own.
    let mut old_files: Vec<PathBuf> = vec![RBLXSYNC_CONFIG.into(), "rblxsync-lock.yml".into()];
    let mut copies = vec![(None, config.universe.id, LockFile::load(&old_files[1])?)];
    for (name, environment) in &config.environments {
        let path = PathBuf::from(format!("rblxsync-lock.{name}.yml"));
        copies.push((
            Some(name.as_str()),
            environment.universe.id,
            LockFile::load(&path)?,
        ));
        old_files.push(path);
    }

    if let Some(creator) = config.creator.as_ref().and_then(read_creator) {
        super::set_creator(document, creator);
    }
    let rbx = super::rbx(document);
    if rbx.get("universe").is_none() && config.universe.id != 0 {
        rbx["universe"] = value(config.universe.id as i64);
    }
    if let Some(output) = &config.output_path {
        rbx["output"] = value(slashes(output));
    }
    if let Some(payer) = &config.badge_payment_source {
        rbx["badge_payment_source"] = value(payer.to_lowercase());
    }

    let mut moved_ids = 0;
    for (section, entries) in [
        ("passes", &config.game_passes),
        ("products", &config.developer_products),
        ("badges", &config.badges),
    ] {
        if entries.is_empty() {
            continue;
        }
        let mut tables = Table::new();
        tables.set_implicit(true);
        let mut keys = HashSet::new();
        for entry in entries {
            let key = key_for(&entry.name, &mut keys);
            let icon = entry.icon.as_ref().map(|icon| config.assets_dir.join(icon));
            tables[&key] = Item::Table(describe(entry, icon.as_deref()));
            for (environment, universe, old) in &copies {
                let known = match section {
                    "passes" => &old.game_passes,
                    "products" => &old.developer_products,
                    _ => &old.badges,
                };
                let id = match environment {
                    None => entry.id.or_else(|| id_by_name(known, &entry.name)),
                    Some(name) => {
                        let id = entry.ids.get(*name).copied();
                        id.or_else(|| id_by_name(known, &entry.name))
                    }
                };
                let Some(id) = id else {
                    continue;
                };
                let fields = known
                    .get(&id)
                    .map(|known| fields(known, icon.as_deref()))
                    .unwrap_or_default();
                lock.insert_item(*universe, section, &key, Synced { id, fields });
                moved_ids += 1;
            }
        }
        rbx[section] = Item::Table(tables);
    }
    let mut notes = Vec::new();
    if let Some(game) = game_settings(&config.universe, "universe", &mut notes) {
        rbx["game"] = Item::Table(game);
    }
    let icon = config.universe.settings.get("icon").and_then(Value::as_str);
    if let Some(icon) = icon.map(|icon| config.assets_dir.join(icon)) {
        if rbx.get("game").is_none() {
            rbx["game"] = Item::Table(Table::new());
        }
        rbx["game"]["icon"] = value(slashes(&icon));
        for (_, universe, old) in &copies {
            let known = old.thumbnails.icon.as_ref();
            if let Some(hash) = known.and_then(|known| same_image(&icon, &known.hash)) {
                let fields = Fields::from([("icon".to_string(), hash.as_str().into())]);
                let id = *universe;
                lock.insert_item(id, "game", "settings", Synced { id, fields });
            }
        }
    }
    let mut thumbnails = Table::new();
    for (usage, pictures) in [
        ("game_page", &config.thumbnails.game_page),
        ("home_page", &config.thumbnails.home_page),
    ] {
        if pictures.is_empty() {
            continue;
        }
        let mut list = Array::new();
        for picture in pictures {
            let path = config.assets_dir.join(&picture.image);
            match &picture.alt_text {
                None => list.push(slashes(&path)),
                Some(alt_text) => {
                    let mut described = InlineTable::new();
                    described.insert("image", slashes(&path).into());
                    described.insert("alt_text", alt_text.into());
                    list.push(described);
                }
            }
            for (_, universe, old) in &copies {
                let uploads = match usage {
                    "game_page" => &old.thumbnails.game_page,
                    _ => &old.thumbnails.home_page,
                };
                for upload in uploads {
                    let id = match &upload.id {
                        Value::String(id) => id.clone(),
                        Value::Number(id) => id.to_string(),
                        _ => continue,
                    };
                    if let Some(hash) = same_image(&path, &upload.hash) {
                        lock.insert_image(*universe, usage, &hash, id);
                    }
                }
            }
        }
        thumbnails[usage] = value(list);
    }
    if !thumbnails.is_empty() {
        rbx["thumbnails"] = Item::Table(thumbnails);
    }
    if !config.places.is_empty() {
        let mut tables = Table::new();
        tables.set_implicit(true);
        let mut keys = HashSet::new();
        for place in &config.places {
            let name = place.name.clone().or_else(|| {
                let file = place.file_path.as_ref()?.file_stem()?;
                Some(file.to_string_lossy().into_owned())
            });
            let Some(name) = name else {
                notes.push(format!(
                    "the place {} has no name in {RBLXSYNC_CONFIG}, so it was left out",
                    place.place_id.unwrap_or_default()
                ));
                continue;
            };
            let key = key_for(&name, &mut keys);
            if place.name.is_none() {
                notes.push(format!(
                    "[rbx.places.{key}] is named after its file, check that before you sync"
                ));
            }
            tables[&key] = Item::Table(describe_place(place, &name));
            for (environment, universe, _) in &copies {
                let id = match environment {
                    None => place.place_id,
                    Some(environment) => place.ids.get(*environment).copied(),
                };
                if let Some(id) = id {
                    let fields = Fields::new();
                    lock.insert_item(*universe, "places", &key, Synced { id, fields });
                    moved_ids += 1;
                }
            }
        }
        rbx["places"] = Item::Table(tables);
        notes.push(
            "the place that players start in goes in [rbx.game], and `evi rbx publish` builds it \
             from the project. If it is in [rbx.places] now, take it out there"
                .to_string(),
        );
    }
    if !config.environments.is_empty() {
        let mut environments = Table::new();
        environments.set_implicit(true);
        for (name, environment) in &config.environments {
            let mut table = Table::new();
            table["universe"] = value(environment.universe.id as i64);
            if let Some(prefix) = &environment.name_prefix {
                table["name_prefix"] = value(prefix);
            }
            let path = format!("environments.{name}.universe");
            if let Some(mut game) = game_settings(&environment.universe, &path, &mut notes) {
                game.set_dotted(true);
                table["game"] = Item::Table(game);
            }
            if environment.output_path.is_some() {
                notes.push(format!(
                    "{name} needs no output of its own, one module now has the IDs of every copy"
                ));
            }
            environments[name] = Item::Table(table);
        }
        rbx["environments"] = Item::Table(environments);
    }

    if config.output_path.is_some() {
        notes.push(
            "products now also have a table with their keys in evi.toml, such as \
             `products.my_product`. The lists that rblxsync made are still there"
                .to_string(),
        );
    }
    Ok(Moved {
        summary: format!("{} of {RBLXSYNC_CONFIG} to [rbx]", settings_and(moved_ids)),
        old_files,
        outputs: config.output_path.into_iter().collect(),
        notes,
    })
}

/// The settings of the game itself, as [rbx.game].
fn game_settings(universe: &Universe, path: &str, notes: &mut Vec<String>) -> Option<Table> {
    let mut table = Table::new();
    for (name, setting) in &universe.settings {
        let setting = match (name.as_str(), setting) {
            // Roblox doesn't let these be set this way.
            ("genre" | "icon", _) => continue,
            (_, Value::Null) => {
                notes.push(format!(
                    "evi can't leave {path}.{name} alone in one copy, so set what it should be there"
                ));
                continue;
            }
            ("playable_devices", Value::Sequence(devices)) => {
                let devices = devices.iter().filter_map(Value::as_str);
                value(devices.map(str::to_lowercase).collect::<Array>())
            }
            // Numbers can be in quotes, and "free" is 0.
            ("private_server_cost", Value::String(cost)) => match cost.to_lowercase().as_str() {
                "free" => value(0),
                cost => match cost.parse::<i64>() {
                    Ok(robux) => value(robux),
                    Err(_) => value(cost),
                },
            },
            (_, Value::String(text)) => value(text),
            (_, Value::Number(number)) => value(number.as_i64()?),
            _ => continue,
        };
        table[name] = setting;
    }
    (!table.is_empty()).then_some(table)
}

fn describe_place(place: &Place, name: &str) -> Table {
    let mut table = Table::new();
    table["name"] = value(name);
    if let Some(description) = &place.description {
        table["description"] = value(description);
    }
    if let Some(size) = place.server_size {
        table["server_size"] = value(size as i64);
    }
    if let Some(file) = place.file_path.as_ref().filter(|_| place.publish) {
        table["file"] = value(slashes(file));
    }
    if place.create {
        table["create"] = value(true);
    }
    table
}

fn read_creator(creator: &Value) -> Option<Creator> {
    let id = &creator["id"];
    Some(Creator {
        id: id.as_u64().or_else(|| id.as_str()?.parse().ok())?,
        kind: match creator["type"].as_str()? {
            "user" => CreatorType::User,
            "group" => CreatorType::Group,
            _ => return None,
        },
    })
}

fn describe(entry: &Entry, icon: Option<&Path>) -> Table {
    let mut table = Table::new();
    table["name"] = value(&entry.name);
    if let Some(description) = &entry.description {
        table["description"] = value(description);
    }
    if let Some(price) = entry.price {
        table["price"] = value(price as i64);
    }
    for (name, setting) in [
        ("is_for_sale", entry.is_for_sale),
        ("is_enabled", entry.is_enabled),
    ] {
        if let Some(setting) = setting {
            table[name] = value(setting);
        }
    }
    if let Some(icon) = icon {
        table["icon"] = value(slashes(icon));
    }
    table
}

/// What rblxsync knows of something on Roblox, in evi's words.
fn fields(known: &LockEntry, icon: Option<&Path>) -> Fields {
    let mut fields = Fields::from([("name".to_string(), known.name.as_str().into())]);
    let mut set = |name: &str, value: Option<Field>| {
        fields.extend(value.map(|value| (name.to_string(), value)));
    };
    set("description", known.description.as_deref().map(Field::from));
    set("price", known.price.map(Field::from));
    set("is_for_sale", known.is_for_sale.map(Field::from));
    set("is_enabled", known.is_enabled.map(Field::from));
    // The icon doesn't have to be uploaded again if it is still the same.
    let icon = icon.zip(known.icon_hash.as_ref());
    let hash = icon.and_then(|(icon, hash)| same_image(icon, hash));
    set("icon", hash.map(|hash| hash.as_str().into()));
    fields
}

/// evi's hash of an image, if it is still the file with rblxsync's hash.
fn same_image(path: &Path, sha256: &str) -> Option<String> {
    let hash = Sha256::digest(fs::read(path).ok()?);
    let hash: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
    if hash != sha256 {
        return None;
    }
    Some(assets::read_image(path).ok()?.0)
}

fn id_by_name(known: &BTreeMap<u64, LockEntry>, name: &str) -> Option<u64> {
    known
        .iter()
        .find(|(_, entry)| entry.name.eq_ignore_ascii_case(name))
        .map(|(id, _)| *id)
}

/// A short key for evi.toml, such as `shard_pouch` for "Shard Pouch!".
pub fn key_for(name: &str, taken: &mut HashSet<String>) -> String {
    let words: Vec<String> = name
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '\'')
        .map(|word| word.replace('\'', "").to_lowercase())
        .filter(|word| !word.is_empty())
        .collect();
    let base = match words.is_empty() {
        true => "item".to_string(),
        false => words.join("_"),
    };
    let mut key = base.clone();
    let mut count = 1;
    while !taken.insert(key.clone()) {
        count += 1;
        key = format!("{base}_{count}");
    }
    key
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_short_and_different() {
        let mut taken = HashSet::new();
        let mut key = |name| key_for(name, &mut taken);
        assert_eq!(key("Shard Pouch!"), "shard_pouch");
        assert_eq!(key("Shard  pouch"), "shard_pouch_2");
        assert_eq!(key("Dad's 2x Coins"), "dads_2x_coins");
        assert_eq!(key("💎"), "item");
    }
}
