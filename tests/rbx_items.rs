//! Passes, products, and badges with `evi rbx`, against a stand-in for Roblox.

mod common;
#[path = "common/roblox.rs"]
mod roblox;

use std::process::Output;

use common::*;
use roblox::*;
use serde_json::json;

const SHOP: &str = r#"
[rbx]
universe = 5
creator = { type = "group", id = 7 }
output = "src/shared/shop.luau"

[rbx.products.pouch]
name = "Shard Pouch"
description = "A handful of shards."
price = 49
icon = "icons/pouch.svg"

[rbx.passes.vip]
name = "VIP"
price = 199

[rbx.badges.win]
name = "First Win"
icon = "icons/win.png"
"#;

fn shop(config: &str) -> Project {
    let project = Project::empty();
    project.write("evi.toml", config);
    project.write("icons/pouch.svg", SVG);
    project.write("icons/win.png", PNG);
    project
}

fn evi(project: &Project, roblox: &Roblox, args: &[&str]) -> Output {
    project
        .command(args)
        .env("ROBLOX_API_KEY", "test-key")
        .env("EVI_ROBLOX_TEST_SERVER", &roblox.url)
        .output()
        .expect("evi runs")
}

fn sync(project: &Project, roblox: &Roblox) -> String {
    let output = evi(project, roblox, &["rbx", "sync", "--yes"]);
    assert!(output.status.success(), "{}", text(&output));
    text(&output)
}

fn free_game() -> Game {
    Game {
        free_badges: 5,
        ..Game::default()
    }
}

fn changes(roblox: &Roblox) -> Vec<Request> {
    let mut requests = roblox.requests();
    requests.retain(|request| request.method != "GET");
    requests
}

#[test]
fn sync_makes_what_evi_toml_describes() {
    let project = shop(SHOP);
    let (roblox, game) = free_game().start();

    let output = project.run(&["rbx", "check"]);
    let shown = text(&output);
    assert_eq!(output.status.code(), Some(1), "{shown}");
    assert!(shown.contains("3 changes to game 5"), "{shown}");
    assert!(shown.contains("49 Robux"), "{shown}");

    sync(&project, &roblox);
    let requests = changes(&roblox);
    assert_eq!(requests.len(), 3);
    for request in &requests {
        assert!(request.contains(b"\x89PNG") || request.path.contains("game-passes"));
    }
    {
        let game = game.lock().unwrap();
        // A pass with a price is there to be bought.
        assert_eq!(game.items["game-passes"][0]["isForSale"], true);
        let pouch = &game.items["developer-products"][0];
        assert_eq!(pouch["priceInformation"]["defaultPriceInRobux"], 49);
        assert_eq!(game.items["badges"][0]["name"], "First Win");
        assert_eq!(game.free_badges, 4);
    }

    // The game can use the IDs, and there is nothing left to do.
    let module = project.read("src/shared/shop.luau");
    let id = game.lock().unwrap().items["developer-products"][0]["productId"].clone();
    assert!(module.contains(&format!("Id = {id}")), "{module}");
    assert!(module.contains("\tproducts = {\n\t\tpouch = {"), "{module}");
    project.succeed(&["rbx", "check"]);
    assert!(evi(&project, &roblox, &["rbx", "check"]).status.success());
    sync(&project, &roblox);
    assert_eq!(changes(&roblox).len(), 3);
}

#[test]
fn only_what_changed_is_sent() {
    let project = shop(SHOP);
    let (roblox, game) = free_game().start();
    sync(&project, &roblox);

    let config = SHOP
        .replace("price = 49", "price = 59")
        .replace("name = \"First Win\"", "name = \"First Victory\"");
    project.write("evi.toml", config);
    let shown = text(&project.run(&["rbx", "check"]));
    assert!(shown.contains("price: 49 → 59"), "{shown}");
    sync(&project, &roblox);
    let requests = changes(&roblox);
    assert_eq!(requests.len(), 5);
    let price = requests[3..]
        .iter()
        .find(|request| request.path.contains("developer-products"))
        .expect("the product changed");
    assert_eq!(price.field("price").as_deref(), Some("59"));
    assert_eq!(price.field("description"), None);
    assert!(!price.contains(b"\x89PNG"), "the icon was sent again");
    // A new name doesn't make a new badge.
    assert_eq!(game.lock().unwrap().items["badges"].len(), 1);

    project.write("icons/pouch.svg", SVG.replace("red", "blue"));
    assert!(text(&project.run(&["rbx", "check"])).contains("new icon"));
    sync(&project, &roblox);
    let requests = changes(&roblox);
    assert!(requests[5].contains(b"\x89PNG"));
    assert_eq!(requests[5].field("price"), None);
    assert_eq!(requests.len(), 6);
}

#[test]
fn things_that_exist_are_taken_over() {
    let project = shop(SHOP);
    let game = Game {
        items: [
            (
                "developer-products".to_string(),
                vec![
                    json!({ "productId": 11, "name": "Other", "description": "",
                        "priceInformation": { "defaultPriceInRobux": 5 } }),
                    json!({ "productId": 12, "name": "Shard Pouch",
                        "description": "A handful of shards.\r\n",
                        "priceInformation": { "defaultPriceInRobux": 39 } }),
                ],
            ),
            (
                "game-passes".to_string(),
                vec![json!({ "gamePassId": 13, "name": "VIP",
                "isForSale": false, "priceInformation": { "defaultPriceInRobux": 199 } })],
            ),
        ]
        .into(),
        disabled: vec![json!({ "id": 14, "name": "First Win", "enabled": false,
            "awardingUniverse": { "id": UNIVERSE } })],
        ..free_game()
    };
    let (roblox, game) = game.start();
    // Only its ID leads to a disabled badge.
    project.write(
        "evi.toml",
        SHOP.replace("name = \"First Win\"", "name = \"First Win\"\nid = 14"),
    );
    let shown = sync(&project, &roblox);
    assert!(shown.contains("price: 39 → 49"), "{shown}");
    let requests = changes(&roblox);
    let paths: Vec<_> = requests
        .iter()
        .map(|request| request.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "/developer-products/v2/universes/5/developer-products/12",
            "/legacy-publish/v1/badges/14/icon",
        ]
    );
    // The description is the same, apart from how Roblox keeps it.
    assert_eq!(requests[0].field("description"), None);
    // Nobody asked for the pass to go on sale.
    assert_eq!(
        game.lock().unwrap().items["game-passes"][0]["isForSale"],
        false
    );
    project.succeed(&["rbx", "check"]);

    // Changes in the Creator Hub are found, and pointed out before they go.
    game.lock()
        .unwrap()
        .items
        .get_mut("developer-products")
        .unwrap()[1]["priceInformation"] = json!({ "defaultPriceInRobux": 1000 });
    project.succeed(&["rbx", "check"]);
    let shown = text(&evi(&project, &roblox, &["rbx", "check"]));
    assert!(
        shown.contains("price: 1000 → 49 (was changed on Roblox)"),
        "{shown}"
    );
}

#[test]
fn robux_are_only_spent_when_asked_to() {
    let mut config = SHOP.to_string();
    for index in 0..3 {
        config +=
            &format!("[rbx.badges.b{index}]\nname = \"B{index}\"\nicon = \"icons/win.png\"\n");
    }
    let project = shop(&config);
    let (roblox, game) = Game {
        free_badges: 1,
        ..Game::default()
    }
    .start();
    let output = evi(&project, &roblox, &["rbx", "sync", "--yes"]);
    let shown = text(&output);
    assert!(!output.status.success(), "{shown}");
    assert!(shown.contains("--allow-paid-badges"), "{shown}");
    assert!(
        shown.contains("3 badges would cost 100 Robux each"),
        "{shown}"
    );
    // Everything that is free was still done.
    assert_eq!(changes(&roblox).len(), 3);

    let args = ["rbx", "sync", "--yes", "--allow-paid-badges"];
    assert!(evi(&project, &roblox, &args).status.success());
    assert_eq!(game.lock().unwrap().items["badges"].len(), 4);
}

#[test]
fn a_part_that_fails_does_not_stop_the_rest() {
    let project = shop(SHOP);
    let (roblox, game) = free_game().start();
    game.lock().unwrap().broken = Some(("legacy-badges", 403));
    let output = evi(&project, &roblox, &["rbx", "sync", "--yes"]);
    let shown = text(&output);
    assert!(!output.status.success(), "{shown}");
    assert!(shown.contains("made 2"), "{shown}");
    assert!(shown.contains("scope=legacy-universe.badge%3A5"), "{shown}");

    game.lock().unwrap().broken = None;
    let shown = sync(&project, &roblox);
    assert!(shown.contains("made 1"), "{shown}");

    // Without a look at Roblox, sync can't tell what to change.
    project.write("evi.toml", SHOP.replace("price = 49", "price = 50"));
    game.lock().unwrap().broken = Some(("developer-products", 500));
    let before = changes(&roblox).len();
    let output = evi(&project, &roblox, &["rbx", "check"]);
    assert!(
        text(&output).contains("comparing with evi.lock"),
        "{}",
        text(&output)
    );
    assert!(
        text(&output).contains("price: 49 → 50"),
        "{}",
        text(&output)
    );
    assert_eq!(changes(&roblox).len(), before);
}

#[test]
fn every_copy_of_the_game_has_its_own_ids() {
    let config =
        format!("{SHOP}\n[rbx.environments.live]\nuniverse = 9\nproducts.pouch.price = 99\n");
    let project = shop(&config);
    let (roblox, _) = free_game().start();
    sync(&project, &roblox);
    project.succeed(&["rbx", "check"]);
    let output = project.run(&["rbx", "check", "--env", "live"]);
    let shown = text(&output);
    assert!(shown.contains("3 changes to game 9"), "{shown}");
    assert!(shown.contains("99 Robux"), "{shown}");
    assert!(shown.contains("evi rbx sync --env live"), "{shown}");

    let module = project.read("src/shared/shop.luau");
    assert!(module.contains("= copies[game.GameId] or main"), "{module}");
    assert!(module.contains("[9] = {"), "{module}");
    assert!(module.contains("Price = 99"), "{module}");
    let output = project.run(&["rbx", "check", "--env", "nope"]);
    assert!(text(&output).contains("only live"), "{}", text(&output));
}

#[test]
fn mistakes_are_found_before_anything_is_sent() {
    let (roblox, _) = free_game().start();
    for (from, to, message) in [
        ("price = 49", "price = 0", "at least 1"),
        ("price = 49", "prize = 49", "prize"),
        ("icons/win.png", "icons/lost.png", "icons/lost.png"),
        ("icon = \"icons/win.png\"", "", "needs an icon"),
        ("universe = 5", "", "universe = 1234567890"),
        (
            "[rbx.badges.win]",
            "[rbx.products.b]\nname = \"shard pouch\"\nprice = 1\n[rbx.badges.win]",
            "are both called",
        ),
    ] {
        let project = shop(&SHOP.replace(from, to));
        let output = evi(&project, &roblox, &["rbx", "sync", "--yes"]);
        assert!(!output.status.success());
        assert!(text(&output).contains(message), "{}", text(&output));
    }
    let project = shop(SHOP);
    let output = project.run(&["rbx", "sync", "--yes"]);
    for scope in [
        "game-pass%3A5",
        "developer-product%3A5",
        "manage-and-spend-robux",
    ] {
        assert!(text(&output).contains(scope), "{}", text(&output));
    }
    assert!(changes(&roblox).is_empty());
}

#[test]
fn the_module_passes_evi_check() {
    let project = Project::new();
    let config = project.read("evi.toml");
    let start = config
        .find("# The game on Roblox")
        .expect("template has [rbx]");
    let dev = "[rbx.environments.dev]\nuniverse = 6\n[rbx.environments.dev.products.extra]\n\
               name = \"2x \\\"Coins\\\"\"\nprice = 1\n";
    project.write(
        "evi.toml",
        format!("{}{}\n{dev}", &config[..start], SHOP.trim_start()),
    );
    project.write(
        "src/shared/Use.luau",
        "--!strict\nlocal Shop = require(\"./shop\")\n\n\
         local pouch: Shop.DeveloperProduct = Shop.products.pouch\n\
         for _, product in Shop.DeveloperProducts do\n\
         \tprint(product.Name, product.Id + pouch.Id)\nend\n\nreturn pouch\n",
    );
    project.succeed(&["fmt"]);
    project.succeed(&["check"]);
    let output = project.run(&["build"]);
    assert!(
        text(&output).contains("isn't on Roblox yet"),
        "{}",
        text(&output)
    );
    project.write(
        "src/shared/Use.luau",
        "--!strict\nreturn require(\"./shop\").products.puch\n",
    );
    let output = project.run(&["analyze"]);
    assert!(
        text(&output).contains("puch"),
        "a typo went unnoticed: {}",
        text(&output)
    );
}

#[test]
fn migrate_takes_over_rblxsync() {
    let project = Project::empty();
    project.write("store/pouch.png", PNG);
    project.write("store/win.png", PNG);
    project.write(
        "rblxsync.yml",
        "# Ours\nuniverse:\n  id: 5\nassets_dir: store\n\
         output_path: src/shared/shop.luau\nbadge_payment_source: Group\n\
         environments:\n  dev:\n    universe: { id: 6 }\n\
         developer_products:\n  - name: Shard Pouch\n    id: 501\n    ids: { dev: 601 }\n    \
         price: 49\n    icon: pouch.png\n  - name: New Pack\n    price: 9\n\
         badges:\n  - name: First Win\n    id: 502\n    is_enabled: false\n    icon: win.png\n",
    );
    let hash = "0123";
    project.write(
        "rblxsync-lock.yml",
        format!(
            "game_passes: {{}}\ndeveloper_products:\n  501:\n    name: Shard Pouch\n    price: 39\n    \
             icon_hash: {}\nbadges:\n  502:\n    name: First Win\n    is_enabled: false\n    \
             icon_hash: {hash}\n",
            sha256_of_png()
        ),
    );
    project.write(
        "rblxsync-lock.dev.yml",
        "developer_products:\n  601:\n    name: Shard Pouch\n    price: 49\n",
    );
    let output = project.run(&["init", "--minimal"]);
    assert!(output.status.success(), "{}", text(&output));

    let shown = text(&project.run(&["rbx", "check"]));
    // The price wasn't synced yet, and one product is new. The badge has
    // another icon than the one that was uploaded.
    assert!(shown.contains("price: 39 → 49"), "{shown}");
    assert!(shown.contains("+ product New Pack"), "{shown}");
    assert!(shown.contains("3 changes to game 5"), "{shown}");
    assert_eq!(shown.matches("new icon").count(), 1, "{shown}");
    let shown = text(&project.run(&["rbx", "check", "--env", "dev"]));
    assert!(shown.contains("+ product New Pack"), "{shown}");
    assert!(shown.contains("~ product Shard Pouch"), "{shown}");

    project.write(
        "default.project.json",
        r#"{ "name": "game", "tree": { "$path": "src" } }"#,
    );
    project.succeed(&["sourcemap"]);
    let module = project.read("src/shared/shop.luau");
    for id in [501, 601, 502] {
        assert!(module.contains(&format!("Id = {id}")), "{module}");
    }
    assert!(!project.run(&["migrate"]).status.success());
}

/// The hash that rblxsync has for the test image.
fn sha256_of_png() -> &'static str {
    "6c54d5b23a761aa92da26a45323650a806dee032e1670974e7d48bb0d3c2832a"
}
