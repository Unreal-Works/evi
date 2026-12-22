//! Passes, products, and badges: what evi.toml says about them, and what has to
//! change on Roblox to match it.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::images::{self, Image, Usage};
use crate::assets;
use crate::config::{Device, PrivateServerCost, PrivateServers, RbxConfig};
use crate::lock::{Field, Fields, Lock, Synced};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    Pass,
    Product,
    Badge,
    /// The settings of the game itself.
    Game,
    Place,
    /// The pictures of the game, one item for each spot that has some.
    Thumbnails,
}

impl Kind {
    /// In the order that they are synced in. Someone who works on a place in
    /// Team Create keeps Roblox from changing
    /// the game and its places.
    pub const ALL: [Kind; 6] = [
        Kind::Pass,
        Kind::Product,
        Kind::Badge,
        Kind::Game,
        Kind::Place,
        Kind::Thumbnails,
    ];

    pub fn noun(self) -> &'static str {
        match self {
            Kind::Pass => "pass",
            Kind::Product => "product",
            Kind::Badge => "badge",
            Kind::Game => "game",
            Kind::Place => "place",
            Kind::Thumbnails => "thumbnails",
        }
    }

    /// Its section in evi.toml and evi.lock.
    pub fn section(self) -> &'static str {
        match self {
            Kind::Pass => "passes",
            Kind::Product => "products",
            Kind::Badge => "badges",
            Kind::Game => "game",
            Kind::Place => "places",
            Kind::Thumbnails => "thumbnails",
        }
    }
}

/// Something that evi.toml describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub kind: Kind,
    /// Its key in evi.toml, which never changes on its own.
    pub key: String,
    pub name: String,
    /// The ID that evi.toml insists on.
    pub id: Option<u64>,
    pub fields: Fields,
    /// The prepared image. Its hash is one of the fields.
    pub icon: Option<Vec<u8>>,
    /// Whether to make it when Roblox doesn't have it.
    pub may_create: bool,
    /// The pictures of thumbnails, in order.
    pub images: Vec<Image>,
}

/// The key of the game's settings in evi.lock.
const SETTINGS: &str = "settings";
/// What the settings call private servers that are off.
pub const DISABLED: &str = "disabled";

impl Item {
    fn new(kind: Kind, key: &str, name: &str, id: Option<u64>) -> Self {
        Self {
            kind,
            key: key.to_string(),
            name: name.to_string(),
            id,
            fields: Fields::from([("name".to_string(), name.into())]),
            icon: None,
            may_create: true,
            images: Vec::new(),
        }
    }

    fn set(&mut self, field: &str, value: Option<impl Into<Field>>) {
        if let Some(value) = value {
            self.fields.insert(field.to_string(), value.into());
        }
    }

    fn add_icon(&mut self, path: Option<&Path>) -> Result<()> {
        if let Some(path) = path {
            let (hash, data) = assets::read_image(path)
                .with_context(|| format!("can't use the icon {}", path.display()))?;
            self.set("icon", Some(hash.as_str()));
            self.icon = Some(data);
        }
        Ok(())
    }

    pub fn number(&self, field: &str) -> Option<u64> {
        match self.fields.get(field) {
            Some(Field::Number(value)) => Some(*value),
            _ => None,
        }
    }

    pub fn title(&self) -> String {
        match self.kind {
            Kind::Game => "[rbx.game]".to_string(),
            kind => format!("[rbx.{}.{}]", kind.section(), self.key),
        }
    }
}

/// Whether the icons of the items are read as well.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icons {
    Read,
    Skip,
}

/// Everything in evi.toml, checked for what Roblox would refuse.
pub fn wanted(rbx: &RbxConfig, icons: Icons) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    let mut add = |mut item: Item, icon: Option<&Path>| -> Result<()> {
        if icons == Icons::Read {
            let title = item.title();
            item.add_icon(icon).context(title)?;
        }
        if item.number("price") == Some(0) {
            bail!("{} has a price of 0, Roblox wants at least 1", item.title());
        }
        items.push(item);
        Ok(())
    };
    for (key, pass) in &rbx.passes {
        let mut item = Item::new(Kind::Pass, key, &pass.name, pass.id);
        item.set("description", pass.description.as_deref());
        item.set("price", pass.price);
        item.set("is_for_sale", pass.is_for_sale);
        add(item, pass.icon.as_deref())?;
    }
    for (key, product) in &rbx.products {
        let mut item = Item::new(Kind::Product, key, &product.name, product.id);
        item.set("description", product.description.as_deref());
        item.set("price", Some(product.price));
        add(item, product.icon.as_deref())?;
    }
    for (key, badge) in &rbx.badges {
        let mut item = Item::new(Kind::Badge, key, &badge.name, badge.id);
        item.set("description", badge.description.as_deref());
        item.set("is_enabled", badge.is_enabled);
        add(item, badge.icon.as_deref())?;
    }

    if let Some(game) = &rbx.game {
        let mut item = Item::new(Kind::Game, SETTINGS, SETTINGS, rbx.universe);
        item.fields.clear();
        item.set("name", game.name.as_deref());
        item.set("description", game.description.as_deref());
        item.set("max_players", game.max_players);
        if let Some(devices) = &game.playable_devices {
            item.set("playable_devices", Some(devices_field(devices.clone())));
        }
        item.set(
            "private_server_cost",
            game.private_server_cost.as_ref().map(|cost| match cost {
                PrivateServerCost::Robux(robux) => Field::Number(*robux),
                PrivateServerCost::Word(PrivateServers::Disabled) => DISABLED.into(),
            }),
        );
        if icons == Icons::Read {
            item.add_icon(game.icon.as_deref()).context("[rbx.game]")?;
        }
        if !item.fields.is_empty() {
            items.push(item);
        }
    }
    for (key, place) in &rbx.places {
        let mut item = Item::new(Kind::Place, key, &place.name, place.id);
        item.may_create = place.create;
        if place.name.trim().is_empty() {
            bail!("{} needs a name", item.title());
        }
        item.set("description", place.description.as_deref());
        item.set("server_size", place.server_size);
        items.push(item);
    }

    if let Some(thumbnails) = rbx.thumbnails.as_ref().filter(|_| icons == Icons::Read) {
        for usage in Usage::ALL {
            let mut item = Item::new(
                Kind::Thumbnails,
                usage.key(),
                usage.name(),
                Some(usage.id()),
            );
            item.images = images::read(thumbnails, usage).context("[rbx.thumbnails]")?;
            if item.images.is_empty() {
                continue;
            }
            item.fields = Fields::from([(
                images::FIELD.to_string(),
                images::describe(&item.images).as_str().into(),
            )]);
            items.push(item);
        }
    }

    Ok(items)
}

/// Devices as one setting, in the same order every time.
pub fn devices_field(mut devices: Vec<Device>) -> Field {
    devices.sort();
    devices.dedup();
    let names: Vec<&str> = devices
        .iter()
        .map(|device| match device {
            Device::Computer => "computer",
            Device::Phone => "phone",
            Device::Tablet => "tablet",
            Device::Console => "console",
            Device::Vr => "vr",
        })
        .collect();
    Field::Text(names.join(", "))
}

/// Something that is on Roblox right now. It has every field but the icon.
pub type Live = BTreeMap<Kind, Vec<Synced>>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub field: String,
    /// What it is now, if that is known.
    pub from: Option<Field>,
    pub to: Field,
    /// Someone changed this on Roblox since the last sync.
    pub overwrites: bool,
}

/// One thing to do on Roblox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Step {
    pub item: Item,
    /// `None` to make a new one.
    pub id: Option<u64>,
    pub changes: Vec<Change>,
    /// The Robux that a new badge costs.
    pub cost: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Plan {
    pub steps: Vec<Step>,
    /// Items that are fine on Roblox, but not in evi.lock yet.
    pub found: Vec<(Kind, String, Synced)>,
    /// How many passes, products, and badges on Roblox evi.toml doesn't have.
    pub others: usize,
}

/// What to do to get from `live` to `items`. Without `live`, evi.lock stands in
/// for it.
pub fn plan(items: Vec<Item>, lock: &Lock, universe: u64, live: Option<&Live>) -> Result<Plan> {
    let mut plan = Plan::default();
    let empty = BTreeMap::new();
    let known = |kind: Kind| lock.items(universe, kind.section()).unwrap_or(&empty);

    // The second of two with one name would become a new one on Roblox. If that
    // is what both are for, they have an ID.
    let id_of = |item: &Item| {
        item.id
            .or_else(|| Some(known(item.kind).get(&item.key)?.id))
    };
    for (index, item) in items.iter().enumerate() {
        let same = items[..index].iter().find(|other| {
            other.kind == item.kind
                && other.name.eq_ignore_ascii_case(&item.name)
                && (id_of(item).is_none() || id_of(other).is_none())
        });
        if let Some(other) = same {
            bail!(
                "{} and {} are both called \"{}\"",
                other.title(),
                item.title(),
                item.name
            );
        }
    }

    // Settle the items with an ID first, so that nothing takes theirs by name.
    let mut taken: HashSet<(Kind, u64)> = HashSet::new();
    for item in &items {
        if let Some(id) = item
            .id
            .or_else(|| Some(known(item.kind).get(&item.key)?.id))
            && !taken.insert((item.kind, id))
        {
            bail!(
                "{} has the ID of another {}",
                item.title(),
                item.kind.noun()
            );
        }
    }

    for item in items {
        let known = known(item.kind);
        let id = match item.id.or_else(|| Some(known.get(&item.key)?.id)) {
            Some(id) => Some(id),
            None => {
                let on_roblox: Vec<&Synced> = match live {
                    Some(live) => live.get(&item.kind).into_iter().flatten().collect(),
                    None => known.values().collect(),
                };
                let id = by_name(&item, &on_roblox, &taken)?;
                taken.extend(id.map(|id| (item.kind, id)));
                id
            }
        };
        let Some(id) = id else {
            if !item.may_create && live.is_some() {
                bail!(
                    "the game has no place called \"{}\". If it has another name on Roblox, give \
                     {} its `id`. To make a new place, add `create = true`",
                    item.name,
                    item.title()
                );
            }
            if item.kind == Kind::Badge && !item.fields.contains_key("icon") {
                bail!(
                    "{} needs an icon, Roblox wants one for a new badge",
                    item.title()
                );
            }
            plan.steps.push(Step {
                id: None,
                changes: Vec::new(),
                cost: 0,
                item,
            });
            continue;
        };

        let synced = known.values().find(|other| other.id == id);
        let now = match live {
            None => synced,
            Some(live) => {
                let found = live.get(&item.kind).into_iter().flatten();
                Some(found.into_iter().find(|other| other.id == id).with_context(|| {
                    format!(
                        "{} is {} {id}, which this game doesn't have on Roblox. To make a new \
                         one, remove that ID from evi.lock and evi.toml",
                        item.title(),
                        item.kind.noun()
                    )
                })?)
            }
        };

        let mut changes = Vec::new();
        for (field, to) in &item.fields {
            let last = synced.and_then(|synced| synced.fields.get(field));
            // Roblox makes its own image of an icon, so only evi.lock can tell
            // whether it is still the same.
            let from = match field.as_str() {
                "icon" => last,
                _ => now.and_then(|now| now.fields.get(field)),
            };
            if !from.is_some_and(|from| from.same_as(to)) {
                changes.push(Change {
                    field: field.clone(),
                    from: from.cloned(),
                    to: to.clone(),
                    overwrites: live.is_some()
                        && last.is_some_and(|last| !from.is_some_and(|from| from.same_as(last))),
                });
            }
        }

        if !changes.is_empty() {
            plan.steps.push(Step {
                id: Some(id),
                changes,
                cost: 0,
                item,
            });
        } else if known
            .get(&item.key)
            .is_none_or(|entry| entry.fields != item.fields)
        {
            let fields = item.fields;
            plan.found
                .push((item.kind, item.key, Synced { id, fields }));
        }
    }
    for kind in [Kind::Pass, Kind::Product, Kind::Badge] {
        let on_roblox = live.and_then(|live| live.get(&kind)).into_iter().flatten();
        plan.others += on_roblox
            .filter(|other| !taken.contains(&(kind, other.id)))
            .count();
    }
    Ok(plan)
}

/// The one on Roblox that has the name of an item without an ID.
fn by_name(
    item: &Item,
    on_roblox: &[&Synced],
    taken: &HashSet<(Kind, u64)>,
) -> Result<Option<u64>> {
    let name = item.name.trim().to_lowercase();
    let same: Vec<u64> = on_roblox
        .iter()
        .filter(|other| !taken.contains(&(item.kind, other.id)))
        .filter(|other| match other.fields.get("name") {
            Some(Field::Text(other)) => other.trim().to_lowercase() == name,
            _ => false,
        })
        .map(|other| other.id)
        .collect();
    match same.as_slice() {
        [] => Ok(None),
        [id] => Ok(Some(*id)),
        ids => bail!(
            "Roblox has {} called \"{}\", say which one {} is with one of these:\n{}",
            ids.len(),
            item.name,
            item.title(),
            ids.iter()
                .map(|id| format!("  id = {id}"))
                .collect::<Vec<_>>()
                .join("\n")
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: u64 = 5;

    fn product(key: &str, name: &str, price: u64) -> Item {
        let mut item = Item::new(Kind::Product, key, name, None);
        item.set("price", Some(price));
        item
    }

    fn on_roblox(id: u64, name: &str, price: u64) -> Synced {
        let fields = Fields::from([
            ("name".to_string(), name.into()),
            ("description".to_string(), "".into()),
            ("price".to_string(), price.into()),
        ]);
        Synced { id, fields }
    }

    fn live(products: &[Synced]) -> Live {
        Live::from([(Kind::Product, products.to_vec())])
    }

    fn lock(key: &str, synced: &Item, id: u64) -> Lock {
        let mut lock = Lock::default();
        let fields = synced.fields.clone();
        lock.insert_item(GAME, "products", key, Synced { id, fields });
        lock
    }

    #[test]
    fn makes_only_what_is_not_there() {
        let items = vec![product("a", "Coins", 5), product("b", "Gems", 9)];
        let live = live(&[on_roblox(1, "coins", 5)]);
        let plan = plan(items, &Lock::default(), GAME, Some(&live)).expect("plan");
        // Found by its name, which is written differently.
        assert_eq!(plan.steps[0].id, Some(1));
        assert_eq!(plan.steps[0].changes.len(), 1);
        assert_eq!(plan.steps[1].id, None);
        assert_eq!(plan.steps.len(), 2);
    }

    #[test]
    fn something_that_matches_only_needs_its_id_noted() {
        let live = live(&[on_roblox(1, "Coins", 5)]);
        let plan = plan(
            vec![product("a", "Coins", 5)],
            &Lock::default(),
            GAME,
            Some(&live),
        );
        let plan = plan.expect("plan");
        assert!(plan.steps.is_empty());
        assert_eq!(plan.found[0].2.id, 1);
    }

    #[test]
    fn evi_lock_stands_in_for_roblox() {
        let before = product("a", "Coins", 5);
        let lock = lock("a", &before, 1);
        let same = plan(vec![before], &lock, GAME, None).expect("plan");
        assert_eq!(same, Plan::default());

        let cheaper = plan(vec![product("a", "Coins", 4)], &lock, GAME, None).expect("plan");
        assert_eq!(
            cheaper.steps[0].changes,
            [Change {
                field: "price".to_string(),
                from: Some(5.into()),
                to: 4.into(),
                overwrites: false,
            }]
        );
        // In another copy of the game, everything is new.
        let other = plan(vec![product("a", "Coins", 5)], &lock, 6, None).expect("plan");
        assert_eq!(other.steps[0].id, None);
    }

    #[test]
    fn neither_a_new_name_nor_a_new_key_makes_a_second_one() {
        let lock = lock("a", &product("a", "Coins", 5), 1);
        for live in [None, Some(live(&[on_roblox(1, "Coins", 5)]))] {
            let renamed = plan(vec![product("a", "Gold", 5)], &lock, GAME, live.as_ref());
            assert_eq!(renamed.expect("plan").steps[0].id, Some(1));
            let moved = plan(vec![product("b", "Coins", 5)], &lock, GAME, live.as_ref());
            let moved = moved.expect("plan");
            assert!(moved.steps.is_empty());
            assert_eq!(moved.found[0].1, "b");
        }
    }

    #[test]
    fn points_out_what_was_changed_on_roblox() {
        let lock = lock("a", &product("a", "Coins", 5), 1);
        let live = live(&[on_roblox(1, "Coins", 8)]);
        let plan = plan(vec![product("a", "Coins", 5)], &lock, GAME, Some(&live)).expect("plan");
        let change = &plan.steps[0].changes[0];
        assert_eq!((&change.from, change.overwrites), (&Some(8.into()), true));
    }

    #[test]
    fn does_not_guess_between_two_of_the_same_name() {
        let live = live(&[on_roblox(1, "Coins", 5), on_roblox(2, "Coins", 5)]);
        let items = || vec![product("a", "Coins", 5)];
        let err = plan(items(), &Lock::default(), GAME, Some(&live)).unwrap_err();
        assert!(err.to_string().contains("id = 2"), "{err}");
        // Unless the other one belongs to something else.
        let lock = lock("b", &product("b", "Other", 5), 2);
        let mut both = items();
        both.push(product("b", "Other", 5));
        let plan = plan(both, &lock, GAME, Some(&live)).expect("plan");
        assert_eq!(plan.found[0].2.id, 1);
    }

    #[test]
    fn an_id_that_roblox_does_not_have_is_an_error() {
        let lock = lock("a", &product("a", "Coins", 5), 1);
        let err = plan(
            vec![product("a", "Coins", 5)],
            &lock,
            GAME,
            Some(&live(&[])),
        );
        assert!(err.unwrap_err().to_string().contains("product 1"));
    }
}
