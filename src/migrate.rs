//! `evi migrate`: take over the settings and IDs of the tools that evi replaces.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use toml_edit::{DocumentMut, InlineTable, Item, Table, value};

use crate::assets::lock::{LOCK_FILE, Lock};
use crate::assets::scan::{self, Source};
use crate::commands;
use crate::config::{Creator, DEFAULT_CONFIG_FILE};

pub const ASPHALT_CONFIG: &str = "asphalt.toml";
const ASPHALT_LOCK: &str = "asphalt.lock.toml";

#[derive(Deserialize)]
struct AsphaltConfig {
    creator: Creator,
    #[serde(default)]
    codegen: AsphaltCodegen,
    inputs: BTreeMap<String, AsphaltInput>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct AsphaltCodegen {
    style: Option<String>,
    typescript: bool,
    strip_extensions: bool,
    content: bool,
}

#[derive(Deserialize)]
struct AsphaltInput {
    path: String,
    output_path: PathBuf,
    output_basename: Option<String>,
    #[serde(default = "enabled")]
    bleed: bool,
    #[serde(default)]
    web: BTreeMap<String, AsphaltId>,
}

#[derive(Deserialize)]
struct AsphaltId {
    id: u64,
}

fn enabled() -> bool {
    true
}

#[derive(Deserialize)]
struct AsphaltLock {
    version: Option<u32>,
    #[serde(default)]
    inputs: BTreeMap<String, BTreeMap<String, AsphaltLockEntry>>,
}

#[derive(Deserialize)]
struct AsphaltLockEntry {
    asset_id: u64,
}

/// Read what Asphalt left in the current directory into evi.toml and evi.lock.
pub fn run() -> Result<()> {
    if !Path::new(ASPHALT_CONFIG).is_file() {
        bail!("there is no {ASPHALT_CONFIG} here to take over");
    }
    let config_path = Path::new(DEFAULT_CONFIG_FILE);
    let raw = fs::read_to_string(config_path).with_context(|| {
        format!("failed to read {DEFAULT_CONFIG_FILE}, run `evi init` to make one")
    })?;
    let mut document: DocumentMut = raw
        .parse()
        .with_context(|| format!("failed to parse {DEFAULT_CONFIG_FILE}"))?;
    if document.contains_key("assets") {
        bail!("{DEFAULT_CONFIG_FILE} already has [assets], remove it to migrate again");
    }

    let raw = fs::read_to_string(ASPHALT_CONFIG)
        .with_context(|| format!("failed to read {ASPHALT_CONFIG}"))?;
    let asphalt: AsphaltConfig =
        toml::from_str(&raw).with_context(|| format!("failed to parse {ASPHALT_CONFIG}"))?;

    // The lock comes first: if it can't be read, nothing has changed yet.
    let mut lock = Lock::load(Path::new(LOCK_FILE))?;
    let moved = take_over_lock(&asphalt, &mut lock)?;

    describe_assets(&mut document, &asphalt);
    fs::write(config_path, document.to_string())
        .with_context(|| format!("failed to write {DEFAULT_CONFIG_FILE}"))?;
    if moved > 0 {
        lock.save(Path::new(LOCK_FILE))?;
    }

    tracing::info!("moved the settings of {ASPHALT_CONFIG} to [assets] in {DEFAULT_CONFIG_FILE}");
    if moved > 0 {
        tracing::info!("moved {moved} asset IDs to {LOCK_FILE}, commit it");
    }
    let old: Vec<_> = [ASPHALT_CONFIG, ASPHALT_LOCK]
        .into_iter()
        .filter(|path| Path::new(path).exists())
        .collect();
    tracing::info!(
        "evi no longer reads {}, you can delete it",
        old.join(" and ")
    );
    for output in outputs(&asphalt) {
        commands::ignore_in_git(&output)?;
        if Path::new(".git").exists() && output.exists() {
            tracing::info!(
                "evi writes {0} by itself now, take it out of Git with `git rm --cached {0}`",
                slashes(&output)
            );
        }
    }
    Ok(())
}

/// Copy Asphalt's IDs. Returns how many there were.
fn take_over_lock(asphalt: &AsphaltConfig, lock: &mut Lock) -> Result<usize> {
    if !Path::new(ASPHALT_LOCK).is_file() {
        return Ok(0);
    }
    let raw = fs::read_to_string(ASPHALT_LOCK)
        .with_context(|| format!("failed to read {ASPHALT_LOCK}"))?;
    let old: AsphaltLock =
        toml::from_str(&raw).with_context(|| format!("failed to parse {ASPHALT_LOCK}"))?;
    if old.version != Some(2) {
        bail!(
            "{ASPHALT_LOCK} is from an older Asphalt, run `evi tool asphalt migrate-lockfile` first"
        );
    }

    let mut moved = 0;
    for (name, entries) in &old.inputs {
        for (hash, entry) in entries {
            lock.insert_asset(asphalt.creator, hash.clone(), entry.asset_id);
            moved += 1;
        }
        // Asphalt hashed files as they were on disk, with the line endings that
        // Git had given them. evi doesn't count those.
        let Some(input) = asphalt.inputs.get(name) else {
            continue;
        };
        for path in Source::parse(&evi_path(&input.path))?.files() {
            let data =
                fs::read(&path).with_context(|| format!("failed to read {}", path.display()))?;
            let before = asphalt::hash::Hash::new_from_bytes(&data).to_string();
            if let Some(entry) = entries.get(&before) {
                let extension = path
                    .extension()
                    .map(|ext| ext.to_string_lossy().to_lowercase())
                    .unwrap_or_default();
                let now = scan::hash(&extension, &data);
                lock.insert_asset(asphalt.creator, now, entry.asset_id);
            }
        }
    }
    Ok(moved)
}

fn describe_assets(document: &mut DocumentMut, asphalt: &AsphaltConfig) {
    let mut assets = Table::new();
    let single = asphalt.inputs.len() == 1;
    if single {
        for (name, input) in &asphalt.inputs {
            assets["path"] = value(evi_path(&input.path));
            assets["output"] = value(slashes(&output(name, input)));
        }
    }
    let codegen = &asphalt.codegen;
    // Asphalt's defaults are flat and with extensions.
    if codegen.style.as_deref() != Some("nested") {
        assets["style"] = value("flat");
    }
    if !codegen.strip_extensions {
        assets["extensions"] = value(true);
    }
    if codegen.content {
        assets["content"] = value(true);
    }
    if codegen.typescript {
        assets["typescript"] = value(true);
    }
    if single {
        for input in asphalt.inputs.values() {
            if !input.bleed {
                assets["bleed"] = value(false);
            }
            if !input.web.is_empty() {
                assets["existing"] = Item::Table(existing(input));
            }
        }
    } else {
        let mut inputs = Table::new();
        inputs.set_implicit(true);
        for (name, input) in &asphalt.inputs {
            let mut table = Table::new();
            table["path"] = value(evi_path(&input.path));
            table["output"] = value(slashes(&output(name, input)));
            if !input.bleed {
                table["bleed"] = value(false);
            }
            if !input.web.is_empty() {
                table["existing"] = Item::Table(existing(input));
            }
            inputs[name] = Item::Table(table);
        }
        assets["inputs"] = Item::Table(inputs);
    }
    // Comments at the end of the file stay above the new sections.
    let trailing = document.trailing().as_str().unwrap_or_default().trim();
    let prefix = if trailing.is_empty() {
        "\n".to_string()
    } else {
        format!("\n{trailing}\n\n")
    };
    document.set_trailing("");
    assets.decor_mut().set_prefix(prefix);
    document["assets"] = Item::Table(assets);

    let has_creator = document
        .get("rbx")
        .and_then(Item::as_table_like)
        .is_some_and(|rbx| rbx.contains_key("creator"));
    // An ID of 0 is only a placeholder.
    if !has_creator && asphalt.creator.id != 0 {
        let mut creator = InlineTable::new();
        let owner = asphalt.creator.to_string();
        let kind = owner.split(':').next().unwrap_or_default();
        creator.insert("type", kind.into());
        creator.insert("id", (asphalt.creator.id as i64).into());
        if !document.contains_key("rbx") {
            let mut rbx = Table::new();
            rbx.decor_mut().set_prefix("\n");
            document["rbx"] = Item::Table(rbx);
        }
        document["rbx"]["creator"] = value(creator);
    }
}

fn existing(input: &AsphaltInput) -> Table {
    let mut table = Table::new();
    for (name, asset) in &input.web {
        table[name] = value(asset.id as i64);
    }
    table
}

/// Asphalt always wants a glob, evi reads a folder as everything in it.
fn evi_path(path: &str) -> String {
    let path = path.trim_start_matches("./");
    path.strip_suffix("/**/*").unwrap_or(path).to_string()
}

fn output(name: &str, input: &AsphaltInput) -> PathBuf {
    let name = input.output_basename.as_deref().unwrap_or(name);
    input.output_path.join(format!("{name}.luau"))
}

fn outputs(asphalt: &AsphaltConfig) -> Vec<PathBuf> {
    asphalt
        .inputs
        .iter()
        .map(|(name, input)| output(name, input))
        .collect()
}

fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{AssetStyle, EviConfig};

    fn migrated(evi: &str, asphalt: &str) -> (String, EviConfig) {
        let mut document: DocumentMut = evi.parse().expect("evi.toml");
        describe_assets(
            &mut document,
            &toml::from_str(asphalt).expect("asphalt.toml"),
        );
        let raw = document.to_string();
        let config = toml::from_str(&raw).unwrap_or_else(|err| panic!("{err}\n{raw}"));
        (raw, config)
    }

    #[test]
    fn one_input_becomes_the_section_itself() {
        let (raw, config) = migrated(
            "# Mine\n[project]\nname = \"game\" # keep\n\n# [test]\n# timeout = 5\n",
            "[creator]\ntype = \"group\"\nid = 7\n[codegen]\nstyle = \"nested\"\n\
             [inputs.assets]\npath = \"assets/**/*\"\noutput_path = \"src/shared/generated\"\n\
             [inputs.assets.web]\n\"robux.png\" = { id = 5 }\n",
        );
        assert!(raw.starts_with("# Mine\n[project]\nname = \"game\" # keep\n"));
        assert!(raw.contains("# timeout = 5\n\n[assets]\n"), "{raw}");
        let assets = config.assets.expect("assets");
        assert_eq!(assets.path, "assets");
        assert_eq!(assets.output, Path::new("src/shared/generated/assets.luau"));
        assert_eq!(assets.style, AssetStyle::Nested);
        assert!(assets.extensions, "Asphalt keeps extensions by default");
        assert_eq!(assets.existing["robux.png"], 5);
        assert_eq!(config.rbx.creator.expect("creator").to_string(), "group:7");
    }

    #[test]
    fn several_inputs_keep_their_names() {
        let (_, config) = migrated(
            "",
            "[creator]\ntype = \"user\"\nid = 1\n[codegen]\nstrip_extensions = true\n\
             [inputs.ui]\npath = \"ui/*.png\"\noutput_path = \"src\"\nbleed = false\n\
             [inputs.sfx]\npath = \"./sfx/**/*\"\noutput_path = \"src\"\noutput_basename = \"sounds\"\n",
        );
        let assets = config.assets.expect("assets");
        assert_eq!(assets.style, AssetStyle::Flat);
        assert!(!assets.extensions);
        assert_eq!(assets.inputs["ui"].path, "ui/*.png");
        assert_eq!(assets.inputs["ui"].bleed, Some(false));
        assert_eq!(assets.inputs["sfx"].path, "sfx");
        assert_eq!(assets.inputs["sfx"].output, Path::new("src/sounds.luau"));
    }
}
