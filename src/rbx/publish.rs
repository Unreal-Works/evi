//! `evi rbx publish`: builds places and puts them in front of players.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rbx_dom_weak::WeakDom;
use rbx_dom_weak::types::{ContentType, Variant};

use super::api::{Client, Failure};
use super::items::{Icons, wanted};
use super::{UNIVERSE_HINT, ask, explain, for_environment, items, key, module, refresh, size};
use crate::assets;
use crate::commands;
use crate::config::{EviConfig, RbxConfig};
use crate::lock::{LOCK_FILE, Lock};
use crate::testing::place::Place;
use crate::testing::style::Style;

/// What the place that players start in is called on the command line.
const START: &str = "start";
/// Where evi puts assets that only this computer has.
const LOCAL_ASSET: &str = "rbxasset://evi/";

/// A place to publish.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    key: String,
    source: Source,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Source {
    Project(PathBuf),
    File(PathBuf),
}

/// Publish the places with the given keys, or all of them.
pub async fn publish(
    project: &EviConfig,
    environment: Option<&str>,
    keys: &[String],
    yes: bool,
) -> Result<()> {
    let config = &for_environment(project, environment)?;
    let universe = config.rbx.universe.context(UNIVERSE_HINT)?;
    let targets = targets(config, keys)?;
    let lock = Lock::load(Path::new(LOCK_FILE))?;
    let Some(key) = key::find()? else {
        let scopes = key::scopes(&config.rbx, config.assets.is_some());
        bail!(
            "This needs an API key for Roblox.\n  1. {}",
            key::how_to_get(&scopes)
        );
    };
    let client = Client::new(key)?;
    let start = match targets.iter().any(|target| target.key == START) {
        true => {
            let game = client.game(universe).await;
            game.map_err(|failure| explain(failure, config))?.start
        }
        false => 0,
    };
    let mut places = Vec::new();
    for target in &targets {
        places.push(match target.key.as_str() {
            START => start,
            key => place_id(&config.rbx, &lock, universe, key)?,
        });
    }

    let unsynced = items::plan(wanted(&config.rbx, Icons::Read)?, &lock, universe, None)?;
    if !unsynced.steps.is_empty() {
        tracing::warn!(
            "evi.toml has changes that aren't on Roblox yet, `evi rbx check` shows them"
        );
    }
    module::warn_about_missing_ids(config)?;

    let folder = env::temp_dir().join(format!("evi-publish-{}", std::process::id()));
    fs::create_dir_all(&folder).context("failed to make a folder for the build")?;
    let built = build(project, config, &targets, &folder);
    let _ = fs::remove_dir_all(&folder);
    let built = built?;

    let style = Style::stdout();
    println!(
        "{} to publish to game {universe}\n",
        super::count(targets.len(), "place")
    );
    for ((target, place), (data, _)) in targets.iter().zip(&places).zip(&built) {
        println!(
            "  {} {} {}",
            style.yellow("↑"),
            style.bold(&target.key),
            style.dim(format_args!("{place}, {}", size(data.len())))
        );
    }
    println!();
    if !yes
        && !ask(
            "Publish? Players get this version. [y/N] ",
            "nothing was published",
        )?
    {
        println!("Nothing was published.");
        return Ok(());
    }

    let mut failed = 0;
    for ((target, place), (data, is_xml)) in targets.iter().zip(places).zip(built) {
        match client.publish(universe, place, &data, is_xml).await {
            Ok(version) => println!(
                "  {} {} {}",
                style.green("✓"),
                style.bold(&target.key),
                style.dim(format_args!("version {version}"))
            ),
            Err(failure @ Failure::Key(_)) => return Err(explain(failure, config)),
            Err(failure) => {
                failed += 1;
                println!("  {} {} {failure}", style.red("✗"), style.bold(&target.key));
            }
        }
    }
    if failed > 0 {
        bail!("{} not published", super::count(failed, "place"));
    }
    Ok(())
}

/// The place that players start in comes from the project itself, and others
/// from what they have in evi.toml.
fn targets(config: &EviConfig, keys: &[String]) -> Result<Vec<Target>> {
    let mut targets = vec![Target {
        key: START.to_string(),
        source: Source::Project(config.project.rojo_project.clone()),
    }];
    for (key, place) in &config.rbx.places {
        let source = match (&place.project, &place.file) {
            (Some(_), Some(_)) => {
                bail!("[rbx.places.{key}] has a project and a file, it can only be one of them")
            }
            (Some(project), None) => Source::Project(project.clone()),
            (None, Some(file)) => Source::File(file.clone()),
            (None, None) => continue,
        };
        if key == START {
            bail!("[rbx.places.{START}] needs another key, that one is for the main place");
        }
        targets.push(Target {
            key: key.clone(),
            source,
        });
    }
    if keys.is_empty() {
        return Ok(targets);
    }
    for key in keys {
        if !targets.iter().any(|target| target.key == *key) {
            let known: Vec<_> = targets.iter().map(|target| target.key.as_str()).collect();
            bail!(
                "there is no place \"{key}\" to publish, only {}",
                known.join(", ")
            );
        }
    }
    targets.retain(|target| keys.contains(&target.key));
    Ok(targets)
}

fn place_id(rbx: &RbxConfig, lock: &Lock, universe: u64, key: &str) -> Result<u64> {
    let place = &rbx.places[key];
    let known = lock.items(universe, "places");
    place
        .id
        .or_else(|| Some(known?.get(key)?.id))
        .with_context(|| {
            format!("evi doesn't know [rbx.places.{key}] on Roblox yet, run `evi rbx sync` first")
        })
}

/// Build every place with nothing but uploaded assets in it. Returns the files
/// and whether each is XML.
fn build(
    project: &EviConfig,
    config: &EviConfig,
    targets: &[Target],
    folder: &Path,
) -> Result<Vec<(Vec<u8>, bool)>> {
    module::refresh(project)?;
    let mut files = Vec::new();
    let result = assets::with_uploaded_values(config, || {
        for (index, target) in targets.iter().enumerate() {
            files.push(match &target.source {
                Source::File(file) => file.clone(),
                Source::Project(source) => {
                    let output = folder.join(format!("{index}.rbxl"));
                    commands::build_for_players(config, Some(source), Some(&output), &[])?;
                    output
                }
            });
        }
        Ok(())
    });
    // The copy of the game may belong to someone else, who has other assets.
    refresh(project)?;
    result?;

    let mut built = Vec::new();
    for (file, target) in files.iter().zip(targets) {
        let place = Place::open(file)?;
        if let Some(name) = local_asset(&place.dom) {
            bail!(
                "{name} in the place \"{}\" uses an asset that is only on this computer",
                target.key
            );
        }
        let data = fs::read(file).with_context(|| format!("failed to read {}", file.display()))?;
        let is_xml = file
            .extension()
            .is_some_and(|extension| extension == "rbxlx");
        built.push((data, is_xml));
    }
    Ok(built)
}

/// The first instance that needs a file from this computer.
fn local_asset(dom: &WeakDom) -> Option<String> {
    dom.descendants()
        .find(|instance| {
            instance.properties.values().any(|value| match value {
                Variant::String(text) => text.contains(LOCAL_ASSET),
                Variant::ContentId(id) => id.as_str().contains(LOCAL_ASSET),
                Variant::Content(content) => {
                    matches!(content.value(), ContentType::Uri(uri) if uri.contains(LOCAL_ASSET))
                }
                _ => false,
            })
        })
        .map(|instance| dom.full_path_of(instance.referent(), "."))
}
