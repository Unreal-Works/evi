//! `evi rbx import`: describes a game that exists in evi.toml.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use toml_edit::{Array, DocumentMut, InlineTable, Item as TomlItem, Table, value};

use super::api::Client;
use super::items::{Icons, Item, Kind, wanted};
use super::{UNIVERSE_HINT, count, explain, key, module};
use crate::config::{Creator, EviConfig, GameConfig, PassConfig, ProductConfig, RbxConfig};
use crate::lock::{Field, Fields, LOCK_FILE, Lock, Synced};
use crate::testing::style::Style;

/// Add everything that `path` doesn't have yet. What it has stays as it is.
pub async fn import(config: &EviConfig, path: &Path, universe: Option<u64>) -> Result<()> {
    let rbx = &config.rbx;
    let universe = match (rbx.universe, universe) {
        (Some(ours), Some(other)) if ours != other => bail!(
            "evi.toml is for the game {ours}, not {other}. Copies of a game go in \
             [rbx.environments]"
        ),
        (ours, given) => ours.or(given).context(UNIVERSE_HINT)?,
    };
    let raw = fs::read_to_string(path).with_context(|| {
        format!(
            "failed to read {}, run `evi init` to make it",
            path.display()
        )
    })?;
    let mut document: DocumentMut = raw
        .parse()
        .with_context(|| format!("failed to parse {}", path.display()))?;
    let mut lock = Lock::load(Path::new(LOCK_FILE))?;

    let Some(key) = key::find()? else {
        bail!(
            "This needs an API key for Roblox.\n  1. {}",
            key::how_to_get(&key::scopes(&everything(rbx, universe), true))
        );
    };
    let client = Client::new(key)?;
    let explain = |failure| {
        let config = EviConfig {
            rbx: everything(rbx, universe),
            ..config.clone()
        };
        explain(failure, &config)
    };
    let game = client.game(universe).await.map_err(explain)?;
    let start = game.start;
    if let Some(owner) = game.owner {
        set_creator(&mut document, owner);
    }
    let section = rbx_section(&mut document);
    if section.get("universe").is_none() {
        section["universe"] = value(universe as i64);
    }

    let ours = wanted(rbx, Icons::Skip)?;
    let mut added = Vec::new();
    if rbx.game.is_none() {
        section["game"] = TomlItem::Table(table(&game.settings.fields));
        let id = universe;
        let fields = game.settings.fields;
        lock.insert_item(
            universe,
            Kind::Game.section(),
            "settings",
            Synced { id, fields },
        );
        added.push("the settings of the game".to_string());
    }

    for kind in [Kind::Pass, Kind::Product, Kind::Badge, Kind::Place] {
        let mut on_roblox = client.list(kind, universe).await.map_err(explain)?;
        on_roblox.retain(|other| !has(&ours, &lock, universe, kind, other));
        if kind == Kind::Place {
            on_roblox.retain(|place| place.id != start);
            for place in &mut on_roblox {
                *place = client.place(universe, place.id).await.map_err(explain)?;
            }
        }
        if on_roblox.is_empty() {
            continue;
        }

        let mut keys: HashSet<String> = ours
            .iter()
            .filter(|item| item.kind == kind)
            .map(|item| item.key.clone())
            .collect();
        if section.get(kind.section()).is_none() {
            let mut table = Table::new();
            table.set_implicit(true);
            section[kind.section()] = TomlItem::Table(table);
        }
        let mut number = 0;
        for mut other in on_roblox {
            if let Some(Field::Text(description)) = other.fields.get("description")
                && description.is_empty()
            {
                other.fields.remove("description");
            }
            // What is usual needs no line.
            for usual in ["is_enabled", "is_for_sale"] {
                if other.fields.get(usual) == Some(&Field::Bool(true)) {
                    other.fields.remove(usual);
                }
            }
            if kind == Kind::Product {
                other.fields.remove("is_for_sale");
                // evi.toml needs a price, and Roblox may not have one.
                if !other.fields.contains_key("price") {
                    tracing::warn!(
                        "product {} has no price on Roblox, so it was left out",
                        other.id
                    );
                    continue;
                }
            }
            let name = match other.fields.get("name") {
                Some(Field::Text(name)) => name.clone(),
                _ => String::new(),
            };
            let key = key_for(&name, &mut keys);
            section[kind.section()][&key] = TomlItem::Table(table(&other.fields));
            lock.insert_item(universe, kind.section(), &key, other);
            number += 1;
        }
        if number > 0 {
            added.push(count_of(kind, number));
        }
    }

    let raw = document.to_string();
    let config: EviConfig =
        toml::from_str(&raw).context("evi can't describe what this game has on Roblox")?;
    fs::write(path, raw).with_context(|| format!("failed to write {}", path.display()))?;
    lock.save(Path::new(LOCK_FILE))?;
    module::refresh(&config)?;

    let style = Style::stdout();
    if added.is_empty() {
        println!("{} evi.toml has everything already", style.green("✓"));
    } else {
        println!(
            "{} Added {} to evi.toml",
            style.green("✓"),
            added.join(", ")
        );
        println!(
            "Icons and thumbnails stay the way they are on Roblox. Disabled badges aren't listed \
             there, add those yourself with their `id`."
        );
    }
    Ok(())
}

/// A project that uses all of `evi rbx`, for a key that can do the same.
fn everything(rbx: &RbxConfig, universe: u64) -> RbxConfig {
    let mut rbx = rbx.clone();
    rbx.universe = Some(universe);
    rbx.game.get_or_insert_with(GameConfig::default);
    rbx.passes.entry("any".to_string()).or_insert(PassConfig {
        name: String::new(),
        description: None,
        price: None,
        is_for_sale: None,
        icon: None,
        id: None,
    });
    rbx.products
        .entry("any".to_string())
        .or_insert(ProductConfig {
            name: String::new(),
            description: None,
            price: 1,
            icon: None,
            id: None,
        });
    rbx
}

/// Whether evi.toml already describes something that is on Roblox.
fn has(ours: &[Item], lock: &Lock, universe: u64, kind: Kind, other: &Synced) -> bool {
    let known = lock.items(universe, kind.section());
    let mut ours = ours.iter().filter(|item| item.kind == kind);
    ours.any(|item| {
        match item.id.or_else(|| Some(known?.get(&item.key)?.id)) {
            Some(id) => id == other.id,
            // The next sync finds these by their name.
            None => match other.fields.get("name") {
                Some(Field::Text(name)) => name.trim().eq_ignore_ascii_case(item.name.trim()),
                _ => false,
            },
        }
    })
}

fn table(fields: &Fields) -> Table {
    let mut table = Table::new();
    // The name reads best on top.
    let (name, others): (Vec<_>, Vec<_>) = fields.iter().partition(|(field, _)| *field == "name");
    for (field, setting) in name.into_iter().chain(others) {
        table[field] = match setting {
            Field::Text(devices) if field == "playable_devices" => {
                let devices = devices.split(", ").filter(|device| !device.is_empty());
                value(devices.collect::<Array>())
            }
            Field::Text(text) => value(text),
            Field::Number(number) => value(*number as i64),
            Field::Bool(setting) => value(*setting),
        };
    }
    table
}

fn count_of(kind: Kind, number: usize) -> String {
    match kind {
        Kind::Pass if number > 1 => format!("{number} passes"),
        kind => count(number, kind.noun()),
    }
}

/// Add a section at the end, below any comments that are there.
fn append(document: &mut DocumentMut, name: &str, mut table: Table) {
    let trailing = document.trailing().as_str().unwrap_or_default().trim();
    let prefix = if trailing.is_empty() {
        "\n".to_string()
    } else {
        format!("\n{trailing}\n\n")
    };
    document.set_trailing("");
    table.decor_mut().set_prefix(prefix);
    document[name] = TomlItem::Table(table);
}

/// The section, made if it isn't there.
fn rbx_section(document: &mut DocumentMut) -> &mut TomlItem {
    if !document.contains_key("rbx") {
        append(document, "rbx", Table::new());
    }
    let section = &mut document["rbx"];
    if let Some(rbx) = section.as_table_mut().filter(|rbx| rbx.is_implicit()) {
        add_header(rbx);
    }
    section
}

/// Give [rbx] a header when there is only something like [rbx.assets]. It goes on
/// top of that, below what the file starts with.
fn add_header(rbx: &mut Table) {
    rbx.set_implicit(false);
    let tables = rbx.iter_mut().filter_map(|(_, item)| item.as_table_mut());
    let Some(first) = tables
        .filter(|table| !table.is_implicit())
        .min_by_key(|table| table.position())
    else {
        return;
    };
    let above = first.decor().prefix().and_then(|prefix| prefix.as_str());
    let above = above.unwrap_or_default().to_string();
    // A comment right above the first section is about that one.
    let end = match above.rfind("\n\n") {
        Some(blank) => blank + 2,
        None => usize::from(above.starts_with('\n')),
    };
    let (others, own) = above.split_at(end);
    first.decor_mut().set_prefix(format!("\n{own}"));
    rbx.decor_mut().set_prefix(others);
}

fn set_creator(document: &mut DocumentMut, creator: Creator) {
    let rbx = rbx_section(document);
    // An ID of 0 is only a placeholder.
    if creator.id == 0 || rbx.get("creator").is_some() {
        return;
    }
    let owner = creator.to_string();
    let kind = owner.split(':').next().unwrap_or_default();
    let mut table = InlineTable::new();
    table.insert("type", kind.into());
    table.insert("id", (creator.id as i64).into());
    rbx["creator"] = value(table);
}

/// A short key for evi.toml, such as `shard_pouch` for "Shard Pouch!".
fn key_for(name: &str, taken: &mut HashSet<String>) -> String {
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
    fn the_section_goes_below_the_start_of_the_file() {
        let changed = |raw: &str| {
            let mut document: DocumentMut = raw.parse().expect("toml");
            rbx_section(&mut document)["universe"] = value(5);
            document.to_string()
        };
        assert_eq!(
            changed("#:schema url\n\n[rbx.assets]\npath = \"art\"\n"),
            "#:schema url\n\n[rbx]\nuniverse = 5\n\n[rbx.assets]\npath = \"art\"\n"
        );
        assert_eq!(
            changed("[fmt]\n\n# Drawn by me\n[rbx.assets]\n"),
            "[fmt]\n\n[rbx]\nuniverse = 5\n\n# Drawn by me\n[rbx.assets]\n"
        );
        assert_eq!(
            changed("[rbx]\n# Mine\n[rbx.assets]\n"),
            "[rbx]\nuniverse = 5\n# Mine\n[rbx.assets]\n"
        );
        assert_eq!(changed("[fmt]\n"), "[fmt]\n\n[rbx]\nuniverse = 5\n");
    }

    #[test]
    fn keys_are_short_and_different() {
        let mut taken = HashSet::new();
        let mut key = |name| key_for(name, &mut taken);
        assert_eq!(key("Shard Pouch!"), "shard_pouch");
        assert_eq!(key("Shard  pouch"), "shard_pouch_2");
        assert_eq!(key("Dad's 2x Coins"), "dads_2x_coins");
    }
}
