//! The Luau module with the IDs of passes, products, and badges.
//!
//! It holds every copy of the game and picks the one that is running, so a test
//! universe never needs another build.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;

use super::items::{Icons, Item, Kind, wanted};
use crate::assets;
use crate::assets::codegen::{check_output, escape, luau_key};
use crate::config::{EviConfig, RbxConfig};
use crate::lock::{Field, LOCK_FILE, Lock};

/// What gets a table with keys.
const TABLES: [Kind; 4] = [Kind::Pass, Kind::Product, Kind::Badge, Kind::Place];

const TYPES: &str = "\
export type Universe = {
	Id: number,
	Name: string?,
	Description: string?,
	PlayableDevices: { string }?,
	MaxPlayers: number?,
	PrivateServerCost: (number | \"disabled\")?,
}

export type GamePass = {
	Id: number,
	Name: string,
	Description: string?,
	Price: number?,
	IsForSale: boolean?,
}

export type DeveloperProduct = {
	Id: number,
	Name: string,
	Description: string?,
	Price: number?,
}

export type Badge = {
	Id: number,
	Name: string,
	Description: string?,
	IsEnabled: boolean?,
}

export type Place = {
	Id: number,
	Name: string,
	Description: string?,
	ServerSize: number?,
}
";

const LISTS: &str = "\
local function list(items: any): { any }
	local all: { any } = {}
	for _, item in items do
		table.insert(all, item)
	end
	table.sort(all, function(a: any, b: any)
		return a.Id < b.Id
	end)
	return all
end

";

/// Bring the module up to date with evi.toml and evi.lock.
pub fn refresh(config: &EviConfig) -> Result<()> {
    let Some(output) = &config.rbx.output else {
        return Ok(());
    };
    check_output("[rbx]", output)?;
    let lock = Lock::load(Path::new(LOCK_FILE))?;
    let game = Game::new(&config.rbx, &lock)?;
    let mut copies = Vec::new();
    for name in config.rbx.environments.keys() {
        let environment = config.rbx.environment(Some(name))?;
        copies.push((name.as_str(), Game::new(&environment, &lock)?));
    }
    assets::write_module(config, output, to_luau(&game, &copies))
}

/// Players would be offered things that don't exist.
pub fn warn_about_missing_ids(config: &EviConfig) -> Result<()> {
    if config.rbx.output.is_none() {
        return Ok(());
    }
    let lock = Lock::load(Path::new(LOCK_FILE))?;
    for (item, _) in Game::new(&config.rbx, &lock)?
        .items
        .iter()
        .filter(|(_, id)| *id == 0)
    {
        tracing::warn!(
            "{} \"{}\" isn't on Roblox yet, so its ID in the game is 0. `evi rbx sync` makes it",
            item.kind.noun(),
            item.name
        );
    }
    Ok(())
}

/// One copy of the game with everything it has.
struct Game {
    universe: u64,
    items: Vec<(Item, u64)>,
}

impl Game {
    fn new(rbx: &RbxConfig, lock: &Lock) -> Result<Self> {
        let universe = rbx.universe.unwrap_or_default();
        let items = wanted(rbx, Icons::Skip)?
            .into_iter()
            .map(|item| {
                let known = lock.items(universe, item.kind.section());
                let synced = known.and_then(|items| items.get(&item.key));
                // Nothing on Roblox has the ID 0.
                let id = item.id.or(synced.map(|synced| synced.id)).unwrap_or(0);
                (item, id)
            })
            .collect();
        Ok(Self { universe, items })
    }

    /// Tables by the key in evi.toml, and the lists that rblxsync has.
    fn to_luau(&self) -> String {
        let mut out = format!(
            "{{\n\tUniverse = {{ Id = {} }} :: Universe,\n",
            self.universe
        );
        for kind in Kind::ALL {
            let _ = writeln!(out, "\t{} = {{", kind.section());
            for (item, id) in self.items.iter().filter(|(item, _)| item.kind == kind) {
                let key = luau_key(&item.key);
                let _ = writeln!(out, "\t\t{key} = {{\n\t\t\tId = {id},");
                write_fields(&mut out, item, "\t\t\t");
                let _ = writeln!(out, "\t\t}} :: {},", class(kind));
            }
            let _ = writeln!(out, "\t}},");
        }
        out + "}"
    }
}

fn write_fields(out: &mut String, item: &Item, indent: &str) {
    for (field, name) in [
        ("name", "Name"),
        ("description", "Description"),
        ("price", "Price"),
        ("is_for_sale", "IsForSale"),
        ("is_enabled", "IsEnabled"),
        ("playable_devices", "PlayableDevices"),
        ("max_players", "MaxPlayers"),
        ("server_size", "ServerSize"),
        ("private_server_cost", "PrivateServerCost"),
    ] {
        let value = match item.fields.get(field) {
            None => continue,
            Some(Field::Text(devices)) if field == "playable_devices" => {
                let devices: Vec<String> = devices
                    .split(", ")
                    .filter(|device| !device.is_empty())
                    .map(|device| format!("\"{device}\""))
                    .collect();
                format!("{{ {} }}", devices.join(", "))
            }
            Some(value) => luau_value(value),
        };
        let _ = writeln!(out, "{indent}{name} = {value},");
    }
}

fn class(kind: Kind) -> &'static str {
    match kind {
        Kind::Pass => "GamePass",
        Kind::Product => "DeveloperProduct",
        Kind::Badge => "Badge",
        Kind::Game | Kind::Thumbnails => "Universe",
        Kind::Place => "Place",
    }
}

fn luau_value(value: &Field) -> String {
    match value {
        Field::Text(text) => format!("\"{}\"", escape(text)),
        value => value.to_string(),
    }
}

fn to_luau(game: &Game, copies: &[(&str, Game)]) -> String {
    let mut out = format!(
        "--!strict\n-- @generated\n-- Generated by evi from evi.toml. Changes here are \
         overwritten.\n\n{TYPES}\n"
    );
    let _ = writeln!(out, "local main = {}\n", game.to_luau());
    if !copies.is_empty() {
        let _ = writeln!(out, "local copies: {{ [number]: any }} = {{");
        for (name, copy) in copies {
            let _ = writeln!(
                out,
                "-- {}\n[{}] = {},",
                escape(name),
                copy.universe,
                copy.to_luau()
            );
        }
        out.push_str("}\n\n");
        out.push_str("local this: typeof(main) = copies[game.GameId] or main\n\n");
    }
    let this = if copies.is_empty() { "main" } else { "this" };
    out.push_str(LISTS);
    let _ = write!(out, "return {{\n\tUniverse = {this}.Universe,\n");
    for kind in TABLES {
        let section = kind.section();
        let _ = writeln!(out, "\t{section} = {this}.{section},");
    }
    for (kind, list) in [
        (Kind::Pass, "GamePasses"),
        (Kind::Product, "DeveloperProducts"),
        (Kind::Badge, "Badges"),
    ] {
        let (section, class) = (kind.section(), class(kind));
        let _ = writeln!(out, "\t{list} = list({this}.{section}) :: {{ {class} }},");
    }
    out.push_str("}\n");
    out
}
