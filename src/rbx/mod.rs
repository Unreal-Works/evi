//! `evi rbx`: keeps Roblox in line with the project.
//!
//! `check` shows what is different. Without an API key it goes by evi.lock, and
//! with one it also looks at Roblox. `sync` shows the same list, asks, and then
//! makes the changes.

mod api;
mod images;
mod import;
mod items;
mod key;
pub mod module;
mod publish;
mod uploads;

use std::io::{self, BufRead, IsTerminal, Write};
use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};

use crate::assets;
use crate::assets::upload::{self, Status, Upload};
use crate::config::{Creator, CreatorType, EviConfig};
use crate::lock::{Field, Fields, LOCK_FILE, Lock, Synced};
use crate::testing::style::Style;
use crate::tools::ToolExitError;
use api::{Client, Failure};
use items::{Change, Icons, Item, Kind, Live, Plan, Step};

pub use import::import;
pub use publish::publish;

/// What Roblox asks for a badge past the free ones of the day.
const BADGE_PRICE: u64 = 100;

const CREATOR_HINT: &str = "Say who owns the game in evi.toml first:\n\n  [rbx]\n  \
                            creator = { type = \"group\", id = 1234567 } # or \"user\"";
const UNIVERSE_HINT: &str = "Say which game this is in evi.toml first. The number is in the \
                             address of the game in the Creator Hub:\n\n  [rbx]\n  \
                             universe = 1234567890";

pub struct SyncOptions {
    /// Don't ask.
    pub yes: bool,
    /// Pay for badges when the free ones of today are used up.
    pub allow_paid_badges: bool,
}

pub async fn check(config: &EviConfig, environment: Option<&str>) -> Result<()> {
    let config = &for_environment(config, environment)?;
    let status = upload::status(config)?;
    let items = items::wanted(&config.rbx, Icons::Read)?;
    let count = status.files + items.len();

    let mut plan = Plan::default();
    let mut compared = "";
    if !items.is_empty() {
        let universe = config.rbx.universe.context(UNIVERSE_HINT)?;
        let lock = Lock::load(Path::new(LOCK_FILE))?;
        let live = match key::find()? {
            Some(key) => match read_roblox(&Client::new(key)?, universe, &items, &lock).await {
                Ok(live) => Some(live),
                Err(err) => {
                    tracing::warn!("couldn't look at Roblox, comparing with evi.lock: {err}");
                    None
                }
            },
            None => {
                compared = "This only looked at evi.lock. With an API key, evi also finds what \
                            was changed on Roblox.";
                None
            }
        };
        plan = items::plan(items, &lock, universe, live.as_ref())?;
    }

    let style = Style::stdout();
    if plan.others > 0 {
        println!(
            "{}",
            style.dim(format_args!(
                "{} on Roblox that evi.toml doesn't have. `evi rbx import` adds them.\n",
                if plan.others == 1 {
                    "There is 1 thing".to_string()
                } else {
                    format!("There are {} things", plan.others)
                }
            ))
        );
    }
    if status.uploads.is_empty() && plan.steps.is_empty() {
        up_to_date(count);
        if !compared.is_empty() {
            println!("{}", style.dim(compared));
        }
        return Ok(());
    }
    show_uploads(&status, config.rbx.creator);
    show_steps(&plan.steps, config.rbx.universe);
    if !compared.is_empty() {
        println!("\n{}", style.dim(compared));
    }
    if config.rbx.creator.is_none() && !status.uploads.is_empty() {
        println!("\n{CREATOR_HINT}");
    } else {
        let environment = environment.map_or(String::new(), |name| format!(" --env {name}"));
        println!("\nRun `evi rbx sync{environment}` to make Roblox match.");
    }
    Err(ToolExitError {
        tool: "evi rbx check",
        code: 1,
    }
    .into())
}

pub async fn sync(
    project: &EviConfig,
    environment: Option<&str>,
    options: SyncOptions,
) -> Result<()> {
    let config = &for_environment(project, environment)?;
    let status = upload::status(config)?;
    let items = items::wanted(&config.rbx, Icons::Read)?;
    let count = status.files + items.len();
    let mut lock = Lock::load(Path::new(LOCK_FILE))?;
    if !status.uploads.is_empty() && config.rbx.creator.is_none() {
        show_uploads(&status, None);
        println!();
        bail!("{CREATOR_HINT}");
    }

    let universe = match items.is_empty() {
        true => 0,
        false => config.rbx.universe.context(UNIVERSE_HINT)?,
    };
    let mut plan = Plan::default();
    let client = match key::find()? {
        Some(key) => {
            let client = Client::new(key)?;
            if !items.is_empty() {
                let live = read_roblox(&client, universe, &items, &lock)
                    .await
                    .map_err(|failure| explain(failure, config))?;
                plan = items::plan(items, &lock, universe, Some(&live))?;
                price_badges(&client, universe, &mut plan.steps)
                    .await
                    .map_err(|failure| explain(failure, config))?;
            }
            Some(Arc::new(client))
        }
        None => {
            // A fresh copy of the project has nothing to do and no key either.
            plan = items::plan(items, &lock, universe, None)?;
            None
        }
    };

    if !plan.found.is_empty() {
        for (kind, key, synced) in std::mem::take(&mut plan.found) {
            lock.insert_item(universe, kind.section(), &key, synced);
        }
        lock.save(Path::new(LOCK_FILE))?;
    }
    if status.uploads.is_empty() && plan.steps.is_empty() {
        // evi.lock may have brought IDs that the modules don't have yet.
        refresh(project)?;
        up_to_date(count);
        return Ok(());
    }

    show_uploads(&status, config.rbx.creator);
    show_steps(&plan.steps, config.rbx.universe);
    println!();
    let Some(client) = client else {
        let scopes = key::scopes(&config.rbx, status.files > 0);
        bail!(
            "This needs an API key for Roblox.\n  1. {}",
            key::how_to_get(&scopes)
        );
    };
    let mut steps = plan.steps;
    let before = steps.len();
    if !options.allow_paid_badges {
        steps.retain(|step| step.cost == 0);
    }
    let unpaid = before - steps.len();
    if status.uploads.is_empty() && steps.is_empty() {
        bail!("{}", unpaid_badges(unpaid));
    }
    if !options.yes && !confirm(&status.uploads, &steps)? {
        println!("Nothing was changed.");
        return Ok(());
    }

    let result = apply(&client, config, universe, status.uploads, steps, unpaid).await;
    // Whatever worked is ready to use in either case.
    refresh(project)?;
    result
}

/// The project as one of the copies of the game has it.
fn for_environment(config: &EviConfig, environment: Option<&str>) -> Result<EviConfig> {
    Ok(EviConfig {
        rbx: config.rbx.environment(environment)?,
        ..config.clone()
    })
}

fn refresh(config: &EviConfig) -> Result<()> {
    assets::refresh(config)?;
    module::refresh(config)
}

/// Look up what the game has of everything that evi.toml mentions.
async fn read_roblox(
    client: &Client,
    universe: u64,
    items: &[Item],
    lock: &Lock,
) -> Result<Live, Failure> {
    let mut live = Live::new();
    let mut start = None;
    // More than one kind needs to know about the game.
    if items
        .iter()
        .any(|item| matches!(item.kind, Kind::Game | Kind::Thumbnails))
    {
        let game = client.game(universe).await?;
        start = Some(game.start);
        live.insert(Kind::Game, vec![game.settings]);
    }
    for kind in Kind::ALL {
        let mut wanted = items.iter().filter(|item| item.kind == kind).peekable();
        if wanted.peek().is_none() {
            continue;
        }
        if kind == Kind::Game {
            continue;
        }
        if kind == Kind::Thumbnails {
            let start = start.unwrap_or_default();
            let mut found = Vec::new();
            for item in wanted {
                found.push(images::on_roblox(client, universe, start, item, lock).await?);
            }
            live.insert(kind, found);
            continue;
        }
        let mut found = client.list(kind, universe).await?;
        if kind == Kind::Badge {
            // Roblox leaves disabled badges out.
            let known = lock.items(universe, kind.section());
            for item in wanted {
                let synced = known.and_then(|known| known.get(&item.key));
                let Some(id) = item.id.or(synced.map(|synced| synced.id)) else {
                    continue;
                };
                if !found.iter().any(|badge| badge.id == id) {
                    found.extend(client.badge(universe, id).await?);
                }
            }
        }
        if kind == Kind::Place {
            // The list only has names. Look closer at the ones that matter.
            let known = lock.items(universe, kind.section());
            for place in &mut found {
                let is_wanted = items.iter().any(|item| {
                    let synced = known.and_then(|known| known.get(&item.key));
                    let id = item.id.or(synced.map(|synced| synced.id));
                    let name = Field::from(item.name.to_lowercase().as_str());
                    item.kind == kind
                        && match (id, place.fields.get("name")) {
                            (Some(id), _) => id == place.id,
                            (None, Some(Field::Text(other))) => {
                                name.same_as(&other.to_lowercase().as_str().into())
                            }
                            _ => false,
                        }
                });
                if is_wanted && start == Some(place.id) {
                    return Err(Failure::Everything(
                        "one of [rbx.places] is the place that players start in. Its settings \
                         are the ones in [rbx.game], so take it out of [rbx.places]"
                            .to_string(),
                    ));
                }
                if is_wanted {
                    *place = client.place(universe, place.id).await?;
                }
            }
        }
        live.insert(kind, found);
    }
    Ok(live)
}

/// Work out which new badges are free.
async fn price_badges(client: &Client, universe: u64, steps: &mut [Step]) -> Result<(), Failure> {
    let new_badges: Vec<&mut Step> = steps
        .iter_mut()
        .filter(|step| step.item.kind == Kind::Badge && step.id.is_none())
        .collect();
    if new_badges.is_empty() {
        return Ok(());
    }
    let free = client.free_badges(universe).await?;
    for step in new_badges.into_iter().skip(free as usize) {
        step.cost = BADGE_PRICE;
    }
    Ok(())
}

/// Add what to do about a key that isn't good enough.
fn explain(failure: Failure, config: &EviConfig) -> anyhow::Error {
    match failure {
        Failure::Key(_) => anyhow!(
            "{failure}\n  1. {}",
            key::how_to_get(&key::scopes(&config.rbx, config.assets.is_some()))
        ),
        failure => failure.into(),
    }
}

/// Make the changes and note each one right away, so that stopping evi never
/// loses an ID.
async fn apply(
    client: &Arc<Client>,
    config: &EviConfig,
    universe: u64,
    uploads: Vec<Upload>,
    steps: Vec<Step>,
    unpaid: usize,
) -> Result<()> {
    let style = Style::stdout();
    let mut summary = uploads::Summary::default();
    if !uploads.is_empty() {
        let creator = config.rbx.creator.context(CREATOR_HINT)?;
        summary = uploads::upload_all(client.clone(), creator, uploads).await?;
    }

    let mut problems: Vec<String> = summary.fatal.into_iter().collect();
    let (mut made, mut changed, mut left) = (0, 0, 0);
    let mut lock = Lock::load(Path::new(LOCK_FILE))?;
    let payer = config.rbx.badge_payment_source.unwrap_or_else(|| {
        let creator = config.rbx.creator;
        creator.map_or(CreatorType::User, |creator| creator.kind)
    });
    let mut closed: Vec<Kind> = Vec::new();
    for step in steps {
        let Step { item, .. } = &step;
        if summary.interrupted || closed.contains(&item.kind) {
            left += 1;
            continue;
        }
        let result = match step.id {
            None if item.kind == Kind::Place => {
                match client.create_place(universe).await {
                    Ok(id) => {
                        // It can't be deleted, so never lose track of it.
                        let fields = Fields::new();
                        lock.insert_item(
                            universe,
                            item.kind.section(),
                            &item.key,
                            Synced { id, fields },
                        );
                        lock.save(Path::new(LOCK_FILE))?;
                        client.wait_for_place(universe, id).await;
                        client
                            .update_place(universe, id, &item.fields)
                            .await
                            .map(|()| id)
                    }
                    Err(failure) => Err(failure),
                }
            }
            None => client.create(universe, item, payer, step.cost).await,
            Some(id) if item.kind == Kind::Thumbnails => {
                images::update(client, universe, item, &mut lock)
                    .await?
                    .map(|()| id)
            }
            Some(id) => update(client, universe, id, &step).await.map(|()| id),
        };
        match result {
            Ok(id) => {
                let fields = item.fields.clone();
                lock.insert_item(
                    universe,
                    item.kind.section(),
                    &item.key,
                    Synced { id, fields },
                );
                lock.save(Path::new(LOCK_FILE))?;
                let done = if step.id.is_some() {
                    changed += 1;
                    "changed"
                } else {
                    made += 1;
                    "new"
                };
                println!(
                    "  {} {} {} {}",
                    style.green("✓"),
                    item.kind.noun(),
                    style.bold(&item.name),
                    style.dim(format_args!("{done}, {id}"))
                );
            }
            Err(failure @ Failure::Request(..)) => {
                left += 1;
                let hint = match failure {
                    Failure::Request(Some(409), _)
                        if matches!(item.kind, Kind::Game | Kind::Place) =>
                    {
                        ". Someone may have it open in Team Create, everyone has to leave first"
                    }
                    _ => "",
                };
                println!(
                    "  {} {} {} {failure}{hint}",
                    style.red("✗"),
                    item.kind.noun(),
                    style.bold(&item.name)
                );
            }
            Err(failure) => {
                left += 1;
                // The key may still be good for the other kinds.
                closed.push(item.kind);
                let message = explain(failure, config).to_string();
                if !problems.contains(&message) {
                    problems.push(message);
                }
            }
        }
    }

    println!();
    let mut done = Vec::new();
    if summary.done > 0 {
        done.push(format!("uploaded {}", count(summary.done, "asset")));
    }
    if made > 0 {
        done.push(format!("made {made}"));
    }
    if changed > 0 {
        done.push(format!("changed {changed}"));
    }
    if !done.is_empty() {
        println!(
            "Done: {}. Commit {LOCK_FILE}, so that everyone uses the same IDs.",
            done.join(", ")
        );
    }

    let mut remaining = Vec::new();
    if summary.left > 0 {
        remaining.push(format!("{} still to upload", count(summary.left, "asset")));
    }
    if left > 0 {
        remaining.push(format!("{} still to make", count(left, "change")));
    }
    if !remaining.is_empty() {
        problems.push(format!(
            "{}, run `evi rbx sync` again to continue",
            remaining.join(" and ")
        ));
    }
    if unpaid > 0 {
        problems.push(unpaid_badges(unpaid));
    }
    if !problems.is_empty() {
        bail!("{}", problems.join("\n"));
    }
    Ok(())
}

async fn update(client: &Client, universe: u64, id: u64, step: &Step) -> Result<(), Failure> {
    let item = &step.item;
    let changed = |name: &str| step.changes.iter().any(|change| change.field == name);
    let mut fields = item.fields.clone();
    // A badge is replaced as a whole, unless only its icon is new.
    if item.kind != Kind::Badge || step.changes.iter().all(|change| change.field == "icon") {
        fields.retain(|name, _| changed(name));
    }
    let icon = item.icon.as_deref().filter(|_| changed("icon"));
    match item.kind {
        Kind::Place => return client.update_place(universe, id, &fields).await,
        Kind::Game => {
            let of_the_game =
                |field: &str| matches!(field, "playable_devices" | "private_server_cost");
            fields.remove("icon");
            let (game, start): (Fields, Fields) = fields
                .into_iter()
                .partition(|(field, _)| of_the_game(field));
            if !game.is_empty() {
                client.update_game(universe, &game).await?;
            }
            if !start.is_empty() || icon.is_some() {
                let game = client.game(universe).await?;
                if !start.is_empty() {
                    client.update_place(universe, game.start, &start).await?;
                }
                if let Some(icon) = icon {
                    let id = images::upload(client, &game, "icon.png", icon).await?;
                    let icon = format!("assets/{id}");
                    client.update_start(game.start, "icon", icon.into()).await?;
                }
            }
            return Ok(());
        }
        _ => {}
    }
    client.update(universe, id, item.kind, &fields, icon).await
}

fn unpaid_badges(count: usize) -> String {
    format!(
        "{} would cost {BADGE_PRICE} Robux each, since the free ones of today are used up. Wait \
         until midnight UTC, or pay with --allow-paid-badges",
        self::count(count, "badge")
    )
}

fn up_to_date(count: usize) {
    let style = Style::stdout();
    let message = match count {
        0 => "There is nothing to put on Roblox",
        _ => "Roblox matches the project",
    };
    println!("{} {message}", style.green("✓"));
}

fn show_uploads(status: &Status, creator: Option<Creator>) {
    let style = Style::stdout();
    let uploads = &status.uploads;
    if uploads.is_empty() {
        return;
    }
    let whose = creator.map_or(String::new(), |creator| format!(" to {}", name(creator)));
    println!("{} to upload{whose}\n", count(uploads.len(), "asset"));

    let paths: Vec<String> = uploads.iter().map(|upload| path(&upload.path)).collect();
    let width = paths.iter().map(|path| path.chars().count()).max();
    for (upload, path) in uploads.iter().zip(&paths) {
        let padding = " ".repeat(width.unwrap_or(0) - path.chars().count());
        let mut about = format!("{}, {}", upload.kind_name(), size(upload.data.len()));
        if upload.copies > 0 {
            about += &format!(", with {} of it", count_copies(upload.copies));
        }
        println!(
            "  {} {}{padding}  {}",
            style.green("+"),
            style.path(path),
            style.dim(about)
        );
    }

    let moved = uploads
        .iter()
        .filter_map(|upload| upload.owned_by.as_deref())
        .collect::<Vec<_>>();
    if let Some(owner) = moved.first() {
        println!(
            "\n{} on Roblox already, but {}. A new owner needs new uploads.",
            are(moved.len()),
            style.yellow(format!("for {}", owner.replace(':', " ")))
        );
    }
    let sounds = uploads.iter().filter(|upload| upload.is_sound()).count();
    if sounds > 0 {
        println!(
            "\n{} your monthly limit for audio.",
            style.yellow(if sounds == 1 {
                "1 sound counts toward".to_string()
            } else {
                format!("{sounds} sounds count toward")
            })
        );
    }
}

fn show_steps(steps: &[Step], universe: Option<u64>) {
    if steps.is_empty() {
        return;
    }
    let style = Style::stdout();
    println!(
        "{} to game {}\n",
        count(steps.len(), "change"),
        universe.unwrap_or_default()
    );
    for step in steps {
        let item = &step.item;
        let sign = match step.id {
            Some(_) => style.yellow("~"),
            None => style.green("+"),
        };
        println!("  {sign} {} {}", item.kind.noun(), style.bold(&item.name));
        if step.id.is_none() {
            let mut about = vec![
                match item.may_create {
                    true => "new",
                    false => "not in evi.lock yet",
                }
                .to_string(),
            ];
            if let Some(price) = item.number("price") {
                about.push(format!("{price} Robux"));
            }
            println!("      {}", style.dim(about.join(", ")));
            if step.cost > 0 {
                let cost = format!("costs {} Robux to make", step.cost);
                println!("      {}", style.yellow(cost));
            }
        }
        for change in &step.changes {
            let line = match change.field.as_str() {
                images::FIELD => images::list(&item.images),
                _ => describe(change, &style),
            };
            println!("      {line}");
        }
    }

    let any = |field: &str| {
        let mut changes = steps.iter().flat_map(|step| &step.changes);
        changes.any(|change| change.field == field && change.from.is_some())
    };
    if any("price") {
        println!("\nPlayers see a new price right away.");
    }
    if any("private_server_cost") {
        println!(
            "\n{}",
            style.yellow(
                "Another price for private servers cancels everyone's subscription to one."
            )
        );
    }
    let is_new = |kind: Kind| {
        let mut steps = steps.iter();
        steps.any(|step| step.id.is_none() && step.item.kind == kind && step.item.may_create)
    };
    if is_new(Kind::Place) {
        println!("\nA place can never be deleted.");
    }
    if is_new(Kind::Badge) {
        println!(
            "\nA badge can never be deleted. Roblox doesn't list disabled badges, so if one of \
             these exists already, give it that `id` in evi.toml."
        );
    }
}

fn describe(change: &Change, style: &Style) -> String {
    let field = &change.field;
    if field == "icon" {
        return "new icon".to_string();
    }
    let shorten = |value: &Field| {
        const MAX: usize = 60;
        let text = value.to_string();
        match text.char_indices().nth(MAX) {
            Some((end, _)) => format!("{}…", &text[..end]),
            None => text,
        }
    };
    let mut line = match &change.from {
        Some(from) => format!(
            "{field}: {} → {}",
            style.dim(shorten(from)),
            shorten(&change.to)
        ),
        None => format!("{field}: {}", shorten(&change.to)),
    };
    if change.overwrites {
        line += &format!(" {}", style.yellow("(was changed on Roblox)"));
    }
    line
}

fn confirm(uploads: &[Upload], steps: &[Step]) -> Result<bool> {
    let makes_ids = !uploads.is_empty() || steps.iter().any(|step| step.id.is_none());
    let robux: u64 = steps.iter().map(|step| step.cost).sum();
    let mut question = String::new();
    if robux > 0 {
        question += &format!("This spends {robux} Robux. ");
    }
    question += "Do this on Roblox? ";
    if makes_ids {
        question += "New IDs are permanent. ";
    }
    ask(&format!("{question}[y/N] "), "nothing was changed")
}

/// Ask for a yes. Without someone to ask, say what that means.
fn ask(question: &str, otherwise: &str) -> Result<bool> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        bail!("{otherwise}. Add --yes to go on without being asked");
    }
    print!("{question}");
    io::stdout().flush()?;
    let mut answer = String::new();
    io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim().to_lowercase().as_str(), "y" | "yes"))
}

fn name(creator: Creator) -> String {
    creator.to_string().replace(':', " ")
}

fn path(path: &Path) -> String {
    path.display().to_string().replace('\\', "/")
}

fn count(count: usize, noun: &str) -> String {
    match count {
        1 => format!("1 {noun}"),
        count => format!("{count} {noun}s"),
    }
}

fn count_copies(copies: usize) -> String {
    match copies {
        1 => "1 copy".to_string(),
        copies => format!("{copies} copies"),
    }
}

fn are(count: usize) -> String {
    match count {
        1 => "1 of them is".to_string(),
        count => format!("{count} of them are"),
    }
}

fn size(bytes: usize) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}
