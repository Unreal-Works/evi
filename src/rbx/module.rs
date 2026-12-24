//! The Luau module that names what the game has on Roblox: assets, passes,
//! products, badges and places.
//!
//! It holds every copy of the game and picks the one that is running, so a test
//! universe never needs another build. Assets are the same in all of them.

use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::items::{Icons, Item, Kind, wanted};
use crate::assets::codegen::{escape, luau_key, typescript_key};
use crate::assets::{Assets, Table, Values, content, working_values};
use crate::config::{EviConfig, RbxConfig};
use crate::lock::{Field, LOCK_FILE, Lock};
use crate::studio;
use crate::tools::stylua;

/// What gets a table with keys.
const TABLES: [Kind; 4] = [Kind::Pass, Kind::Product, Kind::Badge, Kind::Place];

/// Lists that rblxsync has.
const LISTED: [(Kind, &str); 3] = [
    (Kind::Pass, "GamePasses"),
    (Kind::Product, "DeveloperProducts"),
    (Kind::Badge, "Badges"),
];

/// Runs only when the module holds paths that exist on this computer alone.
/// `game` is nil in Lune, which has no assets to miss.
const LOCAL_GUARD: &str = "\
if game and not game:GetService(\"RunService\"):IsStudio() then
	warn(\"[evi] Some assets in this place are only on one computer. Publish it from `evi build`.\")
end

";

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

/// The same types for roblox-ts, inside a namespace.
const TYPESCRIPT_TYPES: &str = "\
	interface Universe {
		Id: number;
		Name?: string;
		Description?: string;
		PlayableDevices?: string[];
		MaxPlayers?: number;
		PrivateServerCost?: number | \"disabled\";
	}

	interface GamePass {
		Id: number;
		Name: string;
		Description?: string;
		Price?: number;
		IsForSale?: boolean;
	}

	interface DeveloperProduct {
		Id: number;
		Name: string;
		Description?: string;
		Price?: number;
	}

	interface Badge {
		Id: number;
		Name: string;
		Description?: string;
		IsEnabled?: boolean;
	}

	interface Place {
		Id: number;
		Name: string;
		Description?: string;
		ServerSize?: number;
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

/// Bring the module up to date for working on the game.
pub fn refresh(config: &EviConfig) -> Result<()> {
    write(
        config,
        Assets::load(config)?.as_ref(),
        working_values(config),
    )
}

/// Like [`refresh`], and put assets where Studio and Rustudio load them from.
pub fn install(config: &EviConfig) -> Result<()> {
    let assets = Assets::load(config)?;
    let values = working_values(config);
    if let Some(assets) = &assets {
        let content_dirs = studio::content_dirs(&config.studio);
        assets.install(values, &content_dirs);
        content::remove_old(&content_dirs);
    }
    write(config, assets.as_ref(), values)
}

/// Run `build` while the module only has Roblox IDs in it, so that no local path
/// can end up in a place that players join.
///
/// `copy` is the project as the copy of the game that this is for has it. That one
/// may belong to someone else, who has other assets.
pub fn with_uploaded_values(
    project: &EviConfig,
    copy: &EviConfig,
    build: impl FnOnce() -> Result<()>,
) -> Result<()> {
    let assets = Assets::load(copy)?;
    if let Some(assets) = &assets {
        assets.require_uploaded()?;
    }
    let result = write(project, assets.as_ref(), Values::Uploaded).and_then(|()| build());
    let restored = refresh(project);
    result.and(restored)
}

/// Write the module, if the project has one.
pub fn write(config: &EviConfig, assets: Option<&Assets>, values: Values) -> Result<()> {
    let Some(output) = config.rbx.module() else {
        return Ok(());
    };
    // Nothing asked for a module when there is nothing to describe.
    if config.rbx.output.is_none() && !output.exists() && assets.is_some_and(Assets::is_missing) {
        return Ok(());
    }
    if !matches!(
        output.extension().and_then(|extension| extension.to_str()),
        Some("luau" | "lua")
    ) {
        bail!(
            "the output of [rbx] has to be a .luau or .lua file, not {}",
            output.display()
        );
    }
    let assets = assets.map(|assets| assets.table(values)).transpose()?;
    let assets = assets.as_ref();

    let lock = Lock::load(Path::new(LOCK_FILE))?;
    let game = Game::new(&config.rbx, &lock)?;
    let mut copies = Vec::new();
    for name in config.rbx.environments.keys() {
        let environment = config.rbx.environment(Some(name))?;
        copies.push((name.as_str(), Game::new(&environment, &lock)?));
    }

    let mut luau = to_luau(&game, &copies, assets);
    // In the project's own style, or `evi check` would complain about it.
    if config.tools.stylua.enabled {
        match stylua::format_generated(&config.fmt, &luau) {
            Ok(formatted) => luau = formatted,
            Err(err) => tracing::debug!("{err:#}"),
        }
    }
    write_if_changed(output, &luau)?;
    if config.rbx.typescript {
        write_if_changed(
            &output.with_extension("d.ts"),
            &to_typescript(&game, assets),
        )?;
    }
    Ok(())
}

/// Leave an unchanged file alone, so that Rojo and editors don't reload it.
fn write_if_changed(path: &Path, contents: &str) -> Result<()> {
    if fs::read(path).is_ok_and(|current| current == contents.as_bytes()) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    fs::write(path, contents).with_context(|| format!("failed to write {}", path.display()))
}

/// Players would be offered things that don't exist.
pub fn warn_about_missing_ids(config: &EviConfig) -> Result<()> {
    if config.rbx.module().is_none() {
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

    /// Tables by the key in evi.toml.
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

const HEADER: &str =
    "Generated by evi from evi.toml and your assets. Changes here are overwritten.";

fn to_luau(game: &Game, copies: &[(&str, Game)], assets: Option<&Table>) -> String {
    let mut out = format!("--!strict\n-- @generated\n-- {HEADER}\n\n{TYPES}\n");
    if assets.is_some_and(|assets| assets.has_local) {
        out.push_str(LOCAL_GUARD);
    }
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
    for (kind, list) in LISTED {
        let (section, class) = (kind.section(), class(kind));
        let _ = writeln!(out, "\t{list} = list({this}.{section}) :: {{ {class} }},");
    }
    if let Some(assets) = assets {
        let _ = writeln!(out, "\tassets = {},", assets.to_luau(1));
    }
    out.push_str("}\n");
    out
}

/// What the module returns, for roblox-ts.
fn to_typescript(game: &Game, assets: Option<&Table>) -> String {
    let mut out = format!(
        "// @generated\n// {HEADER}\n\ndeclare namespace roblox {{\n{TYPESCRIPT_TYPES}}}\n\n\
         declare const roblox: {{\n\tUniverse: roblox.Universe;\n"
    );
    for kind in TABLES {
        let _ = writeln!(out, "\t{}: {{", kind.section());
        for (item, _) in game.items.iter().filter(|(item, _)| item.kind == kind) {
            let _ = writeln!(
                out,
                "\t\t{}: roblox.{};",
                typescript_key(&item.key),
                class(kind)
            );
        }
        out.push_str("\t};\n");
    }
    for (kind, list) in LISTED {
        let _ = writeln!(out, "\t{list}: roblox.{}[];", class(kind));
    }
    if let Some(assets) = assets {
        let _ = writeln!(out, "\tassets: {};", assets.to_typescript(1));
    }
    out.push_str("};\n\nexport = roblox;\n");
    out
}
