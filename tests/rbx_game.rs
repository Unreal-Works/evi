//! Game settings, places, and publishing with `evi rbx`, against a stand-in for
//! Roblox.

mod common;
#[path = "common/roblox.rs"]
mod roblox;

use std::process::Output;
use std::sync::{Arc, Mutex};

use common::*;
use roblox::*;
use serde_json::json;

const GAME: &str = r#"
[project]
rojo_project = "default.project.json"

[rbx]
universe = 5
creator = { type = "group", id = 7 }
output = "src/roblox.luau"

[rbx.assets]
path = "assets"

[rbx.game]
name = "My Game"
playable_devices = ["phone", "computer"]
max_players = 12
private_server_cost = "disabled"

[rbx.places.lobby]
name = "Lobby"
server_size = 40
project = "lobby.project.json"
"#;

fn project(config: &str) -> Project {
    let project = Project::empty();
    project.write("evi.toml", config);
    for name in ["default", "lobby"] {
        project.write(
            &format!("{name}.project.json"),
            r#"{ "name": "game", "tree": { "$className": "DataModel",
                "ReplicatedStorage": { "Shared": { "$path": "src" } } } }"#,
        );
    }
    project.write("src/Main.luau", "return 1\n");
    project
}

fn on_roblox() -> (Roblox, Arc<Mutex<Game>>) {
    Game {
        universe: json!({
            "rootPlace": "universes/5/places/50", "group": "groups/7", "desktopEnabled": true, "mobileEnabled": false,
            "consoleEnabled": true, "privateServerPriceRobux": 100
        }),
        places: [
            (
                50,
                json!({ "displayName": "Old Name", "description": "Fun.", "serverSize": 12 }),
            ),
            (
                51,
                json!({ "displayName": "lobby", "description": "", "serverSize": 30 }),
            ),
        ]
        .into(),
        ..Game::default()
    }
    .start()
}

fn evi(project: &Project, roblox: &Roblox, args: &[&str]) -> Output {
    project
        .command(args)
        .env("ROBLOX_API_KEY", "test-key")
        .env("EVI_ROBLOX_TEST_SERVER", &roblox.url)
        .output()
        .expect("evi runs")
}

fn succeed(project: &Project, roblox: &Roblox, args: &[&str]) -> String {
    let output = evi(project, roblox, args);
    assert!(output.status.success(), "{}", text(&output));
    text(&output)
}

fn sent(roblox: &Roblox) -> Vec<Request> {
    let mut requests = roblox.requests();
    requests.retain(|request| request.method != "GET");
    requests
}

#[test]
fn settings_of_the_game_and_its_places_are_synced() {
    let project = project(GAME);
    let (roblox, game) = on_roblox();
    let shown = text(&evi(&project, &roblox, &["rbx", "check"]));
    assert!(shown.contains(r#"name: "Old Name" → "My Game""#), "{shown}");
    assert!(
        shown.contains(r#"private_server_cost: 100 → "disabled""#),
        "{shown}"
    );
    assert!(shown.contains("cancels everyone's subscription"), "{shown}");
    assert!(shown.contains("server_size: 30 → 40"), "{shown}");
    assert!(
        !shown.contains("max_players"),
        "it is the same already: {shown}"
    );

    succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    {
        let game = game.lock().unwrap();
        assert_eq!(game.places[&50]["displayName"], "My Game");
        assert_eq!(game.places[&50]["description"], "Fun.");
        assert_eq!(game.places[&51]["serverSize"], 40);
        assert_eq!(game.universe["mobileEnabled"], true);
        assert_eq!(game.universe["consoleEnabled"], false);
        assert!(game.universe["privateServerPriceRobux"].is_null());
    }
    let before = sent(&roblox).len();
    succeed(&project, &roblox, &["rbx", "check"]);
    project.succeed(&["rbx", "check"]);
    succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    assert_eq!(sent(&roblox).len(), before, "nothing was left to change");
}

#[test]
fn a_place_is_only_made_when_evi_toml_says_so() {
    let config = GAME.replace("name = \"Lobby\"", "name = \"Arena\"");
    let project = project(&config);
    let (roblox, game) = on_roblox();
    let output = evi(&project, &roblox, &["rbx", "sync", "--yes"]);
    assert!(text(&output).contains("create = true"), "{}", text(&output));
    assert!(sent(&roblox).is_empty());

    project.write("evi.toml", format!("{config}create = true\n"));
    let shown = succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    assert!(shown.contains("never be deleted"), "{shown}");
    let made = &game.lock().unwrap().places[&501].clone();
    assert_eq!(
        (&made["displayName"], &made["serverSize"]),
        (&json!("Arena"), &json!(40))
    );
    succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    assert_eq!(game.lock().unwrap().places.len(), 3);
}

#[test]
fn the_start_place_has_its_settings_in_one_spot() {
    let project = project(&GAME.replace("name = \"Lobby\"", "name = \"Main\"\nid = 50"));
    let (roblox, _) = on_roblox();
    let output = evi(&project, &roblox, &["rbx", "sync", "--yes"]);
    assert!(text(&output).contains("[rbx.game]"), "{}", text(&output));
    assert!(sent(&roblox).is_empty());
}

#[test]
fn publish_builds_every_place_with_uploaded_assets_only() {
    let project = project(GAME);
    let (roblox, _) = on_roblox();
    project.write("assets/coin.png", PNG);

    let output = evi(&project, &roblox, &["rbx", "publish", "--yes"]);
    assert!(
        text(&output).contains("run `evi rbx sync` first"),
        "{}",
        text(&output)
    );
    let output = evi(&project, &roblox, &["rbx", "publish", "start", "--yes"]);
    assert!(
        text(&output).contains("assets/coin.png"),
        "{}",
        text(&output)
    );
    assert!(sent(&roblox).is_empty());

    succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    let before = sent(&roblox).len();
    let shown = text(&evi(&project, &roblox, &["rbx", "publish"]));
    assert!(shown.contains("nothing was published"), "{shown}");
    assert_eq!(sent(&roblox).len(), before);

    let shown = succeed(&project, &roblox, &["rbx", "publish", "--yes"]);
    assert!(shown.contains("version 7"), "{shown}");
    let published = sent(&roblox).split_off(before);
    let paths: Vec<_> = published
        .iter()
        .map(|request| request.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "/universes/v1/5/places/50/versions?versionType=Published",
            "/universes/v1/5/places/51/versions?versionType=Published",
        ]
    );
    assert!(published[0].body.starts_with(b"<roblox!"));

    succeed(&project, &roblox, &["rbx", "publish", "lobby", "--yes"]);
    assert_eq!(sent(&roblox).len(), before + 3);
    let output = evi(&project, &roblox, &["rbx", "publish", "attic", "--yes"]);
    assert!(
        text(&output).contains("only start, lobby"),
        "{}",
        text(&output)
    );
}

/// The source of the module in a place that was published.
fn published_module(request: &Request) -> String {
    let place = rbx_binary::from_reader(request.body.as_slice()).expect("a place");
    let module = place
        .descendants()
        .find(|child| child.name == "roblox")
        .expect("the module");
    match &module.properties[&"Source".into()] {
        rbx_dom_weak::types::Variant::String(source) => source.clone(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_copy_of_the_game_gets_the_assets_of_its_owner() {
    let project = project(&format!(
        "{}\n[rbx.environments.dev]\nuniverse = 5\ncreator.id = 8\n",
        GAME.replace("universe = 5", "universe = 6")
    ));
    let (roblox, _) = on_roblox();
    project.write("assets/coin.png", PNG);
    let hash = asphalt::hash::Hash::new_from_bytes(PNG).to_string();
    project.write(
        "evi.lock",
        format!(
            "version = 1\n\n[assets.\"group:7\"]\n{hash} = 777\n\n[assets.\"group:8\"]\n{hash} = 888\n"
        ),
    );

    let args = ["rbx", "publish", "start", "--env", "dev", "--yes"];
    succeed(&project, &roblox, &args);
    let published = sent(&roblox).pop().expect("the place");
    let module = published_module(&published);
    assert!(module.contains("coin = \"rbxassetid://888\""), "{module}");
    // It still knows both games.
    assert!(module.contains("Universe = { Id = 6 }"), "{module}");
    assert!(module.contains("[5] = {"), "{module}");
    // The assets of the game itself come back.
    let module = project.read("src/roblox.luau");
    assert!(!module.contains("rbxassetid://888"), "{module}");
}

#[test]
fn development_files_are_never_published() {
    let project = project(GAME);
    let (roblox, _) = on_roblox();
    succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    let before = sent(&roblox).len();
    project.write("src/Main.luau", "return 1\n");
    project.write("src/Main.story.luau", "return 2\n");
    let config = project.read("evi.toml");
    project.write(
        "evi.toml",
        format!("{config}\n[build]\nexclude = [\"*.story.luau\"]\n"),
    );
    succeed(&project, &roblox, &["rbx", "publish", "start", "--yes"]);

    let published = sent(&roblox).split_off(before);
    let place = rbx_binary::from_reader(published[0].body.as_slice()).expect("a place");
    let names: Vec<_> = place.descendants().map(|child| &*child.name).collect();
    assert!(names.contains(&"Main"), "{names:?}");
    assert!(!names.contains(&"Main.story"), "{names:?}");
}

#[test]
fn a_path_to_a_local_asset_is_never_published() {
    let project = project(GAME);
    let (roblox, _) = on_roblox();
    succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    let before = sent(&roblox).len();
    project.write("src/Main.luau", "return \"rbxasset://evi/abc.png\"\n");
    let output = evi(&project, &roblox, &["rbx", "publish", "--yes"]);
    assert!(text(&output).contains("Shared.Main"), "{}", text(&output));
    assert_eq!(sent(&roblox).len(), before);
}

const PICTURES: &str = r#"
[rbx]
universe = 5
creator = { type = "group", id = 7 }

[rbx.game]
icon = "store/icon.png"

[rbx.thumbnails]
game_page = [{ image = "store/a.svg", alt_text = "A" }, "store/b.svg"]
home_page = ["store/a.svg"]
"#;

fn pictures() -> Project {
    let project = Project::empty();
    project.write("evi.toml", PICTURES);
    project.write("store/icon.png", PNG);
    project.write("store/a.svg", SVG);
    project.write("store/b.svg", SVG.replace("red", "blue"));
    project
}

#[test]
fn pictures_are_uploaded_once_and_shown_in_order() {
    let project = pictures();
    let (roblox, game) = on_roblox();
    // A video that evi has nothing to do with.
    game.lock().unwrap().pictures = json!({ "previews": [{ "asset": "assets/99" }] });

    let shown = text(&project.run(&["rbx", "check"]));
    assert!(
        shown.contains("in this order: store/a.svg, store/b.svg"),
        "{shown}"
    );
    succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    let uploads = roblox.uploads();
    assert_eq!(uploads.len(), 3);
    for upload in &uploads {
        assert_eq!(upload.json()["creationContext"]["assetPrivacy"], "openUse");
    }
    {
        let game = game.lock().unwrap();
        assert_eq!(game.pictures["icon"], "assets/1001");
        let page = game.pictures["previews"].as_array().unwrap();
        assert_eq!(page[0], json!({ "asset": "assets/1002", "altText": "A" }));
        assert_eq!(page[1], json!({ "asset": "assets/1003" }));
        assert_eq!(page[2], json!({ "asset": "assets/99" }));
        assert_eq!(game.home_page.len(), 1);
    }
    let before = sent(&roblox).len();
    succeed(&project, &roblox, &["rbx", "check"]);
    project.succeed(&["rbx", "check"]);
    succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    assert_eq!(sent(&roblox).len(), before);

    // Another order takes no upload, and one that is gone leaves the page.
    let config = PICTURES.replace(
        "[{ image = \"store/a.svg\", alt_text = \"A\" }, \"store/b.svg\"]",
        "[\"store/b.svg\", \"store/a.svg\"]",
    );
    project.write("evi.toml", &config);
    succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    project.write("evi.toml", config.replace("\"store/b.svg\", ", ""));
    succeed(&project, &roblox, &["rbx", "sync", "--yes"]);
    assert_eq!(roblox.uploads().len(), 3);
    let page = game.lock().unwrap().pictures["previews"].clone();
    assert_eq!(page.as_array().unwrap().len(), 2);
    assert_eq!(page[0], json!({ "asset": "assets/1002", "altText": "A" }));
}

#[test]
fn a_full_game_page_is_noticed_first() {
    let project = pictures();
    let (roblox, game) = on_roblox();
    let others: Vec<_> = (0..9)
        .map(|id| json!({ "asset": format!("assets/{id}") }))
        .collect();
    game.lock().unwrap().pictures = json!({ "previews": others });
    let output = evi(&project, &roblox, &["rbx", "sync", "--yes"]);
    assert!(text(&output).contains("11 pictures"), "{}", text(&output));
    assert!(sent(&roblox).is_empty());
}

#[test]
fn import_describes_a_game_that_exists() {
    let project = Project::new();
    let (roblox, game) = on_roblox();
    game.lock().unwrap().items = [
        (
            "developer-products".to_string(),
            vec![
                json!({ "productId": 11, "name": "Shard Pouch", "description": "Shiny.",
                    "isForSale": true, "priceInformation": { "defaultPriceInRobux": 49 } }),
                json!({ "productId": 12, "name": "Shard Pouch", "description": "",
                    "priceInformation": { "defaultPriceInRobux": 5 } }),
            ],
        ),
        (
            "badges".to_string(),
            vec![json!({ "id": 13, "name": "First Win", "description": "", "enabled": true })],
        ),
    ]
    .into();
    let shown = succeed(&project, &roblox, &["rbx", "import", "--universe", "5"]);
    assert!(shown.contains("2 products"), "{shown}");
    assert!(sent(&roblox).is_empty(), "an import only reads");

    let config = project.read("evi.toml");
    assert!(config.starts_with("#:schema "), "{config}");
    for part in [
        "universe = 5\n",
        "creator = { type = \"group\", id = 7 }",
        "[rbx.game]\nname = \"Old Name\"",
        "playable_devices = [\"computer\", \"console\"]",
        "[rbx.products.shard_pouch]\nname = \"Shard Pouch\"\ndescription = \"Shiny.\"\nprice = 49",
        "[rbx.products.shard_pouch_2]",
        "[rbx.badges.first_win]\nname = \"First Win\"\n",
        "[rbx.places.lobby]",
        "[rbx.assets]\n",
    ] {
        assert!(config.contains(part), "{part} is not in {config}");
    }
    succeed(&project, &roblox, &["rbx", "import"]);
    assert_eq!(project.read("evi.toml"), config);
    // Two of the same name are fine once each has an ID.
    succeed(&project, &roblox, &["rbx", "check"]);
}

#[test]
fn a_game_that_was_imported_matches() {
    let project = Project::new();
    let (roblox, game) = on_roblox();
    let pass = |id: u64, name: &str| {
        json!({ "gamePassId": id, "name": name, "description": "", "isForSale": false,
            "priceInformation": null })
    };
    game.lock().unwrap().items = [("game-passes".to_string(), vec![pass(21, "VIP")])].into();
    succeed(&project, &roblox, &["rbx", "import", "--universe", "5"]);
    project.succeed(&["rbx", "check"]);
    succeed(&project, &roblox, &["rbx", "check"]);

    // Something new on Roblox is mentioned, but it isn't wrong.
    let passes = vec![pass(21, "VIP"), pass(22, "New")];
    game.lock().unwrap().items = [("game-passes".to_string(), passes)].into();
    let shown = succeed(&project, &roblox, &["rbx", "check"]);
    assert!(shown.contains("evi rbx import"), "{shown}");
    let shown = succeed(&project, &roblox, &["rbx", "import"]);
    assert!(shown.contains("Added 1 pass to evi.toml"), "{shown}");
}
