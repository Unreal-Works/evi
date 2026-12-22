//! `evi migrate`: take over the settings and IDs of the tools that evi replaces.

mod asphalt;
mod rblxsync;

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use toml_edit::{DocumentMut, InlineTable, Item, Table, value};

use crate::commands;
use crate::config::{Creator, DEFAULT_CONFIG_FILE, EviConfig};
use crate::lock::{LOCK_FILE, Lock};

pub use asphalt::ASPHALT_CONFIG;
use rblxsync::RBLXSYNC_CONFIG;
pub use rblxsync::key_for;

/// What became of one tool.
struct Moved {
    summary: String,
    /// Files that evi doesn't need. Not all of them have to exist.
    old_files: Vec<PathBuf>,
    /// Modules that evi writes from now on.
    outputs: Vec<PathBuf>,
    /// What the user has to know or do.
    notes: Vec<String>,
}

/// Whether `run` has something to do in the current directory.
pub fn is_needed() -> bool {
    [ASPHALT_CONFIG, RBLXSYNC_CONFIG]
        .iter()
        .any(|path| Path::new(path).is_file())
}

/// Read what other tools left in the current directory into evi.toml and
/// evi.lock.
pub fn run() -> Result<()> {
    if !is_needed() {
        bail!("there is no {ASPHALT_CONFIG} or {RBLXSYNC_CONFIG} here to take over");
    }
    let config_path = Path::new(DEFAULT_CONFIG_FILE);
    let raw = fs::read_to_string(config_path).with_context(|| {
        format!("failed to read {DEFAULT_CONFIG_FILE}, run `evi init` to make one")
    })?;
    let mut document: DocumentMut = raw
        .parse()
        .with_context(|| format!("failed to parse {DEFAULT_CONFIG_FILE}"))?;
    let mut lock = Lock::load(Path::new(LOCK_FILE))?;

    // Nothing is written before everything could be read.
    let mut moved = Vec::new();
    let mut done_before = Vec::new();
    if Path::new(ASPHALT_CONFIG).is_file() {
        if document.contains_key("assets") {
            done_before.push((ASPHALT_CONFIG, "[assets]"));
        } else {
            moved.push(asphalt::migrate(&mut document, &mut lock)?);
        }
    }
    if Path::new(RBLXSYNC_CONFIG).is_file() {
        if has_items(&document) {
            done_before.push((RBLXSYNC_CONFIG, "[rbx] with passes, products, or badges"));
        } else {
            moved.push(rblxsync::migrate(&mut document, &mut lock)?);
        }
    }
    if moved.is_empty() {
        let (file, section) = done_before[0];
        bail!("{DEFAULT_CONFIG_FILE} already has {section}, remove it to move {file} again");
    }

    let raw = document.to_string();
    toml::from_str::<EviConfig>(&raw).context("evi can't use the settings that it found")?;
    fs::write(config_path, raw)
        .with_context(|| format!("failed to write {DEFAULT_CONFIG_FILE}"))?;
    if lock != Lock::default() {
        lock.save(Path::new(LOCK_FILE))?;
    }

    for tool in &moved {
        tracing::info!("moved {}", tool.summary);
        let old: Vec<String> = tool
            .old_files
            .iter()
            .filter(|path| path.exists())
            .map(|path| slashes(path))
            .collect();
        let them = if old.len() == 1 { "it" } else { "them" };
        tracing::info!(
            "evi doesn't read {}, you can delete {them}",
            old.join(" or ")
        );
        for output in &tool.outputs {
            commands::ignore_in_git(output)?;
            if Path::new(".git").exists() && output.exists() {
                tracing::info!(
                    "evi writes {0} by itself now, take it out of Git with `git rm --cached {0}`",
                    slashes(output)
                );
            }
        }
        for note in &tool.notes {
            tracing::info!("{note}");
        }
    }
    if fs::read_to_string(".env").is_ok_and(|env| env.contains("ASPHALT_API_KEY")) {
        tracing::info!("evi reads its only key from ROBLOX_API_KEY, not from ASPHALT_API_KEY");
    }
    Ok(())
}

fn has_items(document: &DocumentMut) -> bool {
    document
        .get("rbx")
        .and_then(Item::as_table_like)
        .is_some_and(|rbx| {
            ["passes", "products", "badges"]
                .iter()
                .any(|kind| rbx.contains_key(kind))
        })
}

fn settings_and(ids: usize) -> String {
    match ids {
        0 => "the settings".to_string(),
        1 => "the settings and 1 ID".to_string(),
        ids => format!("the settings and {ids} IDs"),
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
    document[name] = Item::Table(table);
}

/// The section, made if it isn't there.
pub fn rbx(document: &mut DocumentMut) -> &mut Item {
    if !document.contains_key("rbx") {
        append(document, "rbx", Table::new());
    }
    &mut document["rbx"]
}

pub fn set_creator(document: &mut DocumentMut, creator: Creator) {
    let rbx = rbx(document);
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

fn slashes(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}
