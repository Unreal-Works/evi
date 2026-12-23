//! What `[build]` in evi.toml leaves out of places for players.

mod common;

use common::*;

const PROJECT: &str = r#"{
  "name": "game",
  "tree": {
    "$className": "DataModel",
    "ReplicatedStorage": {
      "Shared": { "$path": "src/shared" },
      "Packages": { "$path": "Packages" },
      "DevPackages": { "$path": "DevPackages" }
    }
  }
}
"#;

/// Every module returns a word to find it by in the built place.
fn setup() -> Project {
    let project = Project::empty();
    project.write("default.project.json", PROJECT);
    for (file, word) in [
        ("src/shared/Button.luau", "is-button"),
        ("src/shared/ui/Button.story.luau", "is-story"),
        ("src/shared/debug/init.luau", "is-debug"),
        ("src/shared/debug/Panel.luau", "is-panel"),
        ("Packages/Vide.lua", "is-vide"),
        ("DevPackages/Labs.lua", "is-labs"),
        ("DevPackages/_Index/labs/init.lua", "is-index"),
    ] {
        project.write(file, format!("return \"{word}\"\n"));
    }
    // Keeps a reference to something that is left out.
    project.write(
        "src/shared/Link.model.json",
        r#"{ "className": "ObjectValue", "attributes": { "Rojo_Target_Value": "labs" } }"#,
    );
    project.write("DevPackages/Labs.meta.json", r#"{ "id": "labs" }"#);
    project
}

/// Build as binary and as XML, and return the words that are in the place.
#[track_caller]
fn words(project: &Project, args: &[&str]) -> Vec<String> {
    project.succeed(&[&["build"], args].concat());
    project.succeed(&[&["build", "-o", "build/game.rbxlx"], args].concat());
    let place = project.read("build/game.rbxlx");
    let mut words: Vec<_> = place
        .split("return \"is-")
        .skip(1)
        .filter_map(|rest| rest.split('"').next())
        .map(str::to_string)
        .collect();
    words.sort();
    words
}

const EVERYTHING: [&str; 7] = ["button", "debug", "index", "labs", "panel", "story", "vide"];

#[test]
fn dev_packages_are_left_out_by_default() {
    let project = setup();
    assert_eq!(
        words(&project, &[]),
        ["button", "debug", "panel", "story", "vide"]
    );
    let place = project.read("build/game.rbxlx");
    assert!(place.contains("@game/ReplicatedStorage/Packages/Vide"));
    assert!(!place.contains("DevPackages"), "an alias leads nowhere");
    let shown = text(&project.run(&["build"]));
    assert!(shown.contains("left out DevPackages\n"), "{shown}");

    assert_eq!(words(&project, &["--local"]), EVERYTHING);
    project.write("evi.toml", "[build]\ndev_packages = true\n");
    assert_eq!(words(&project, &[]), EVERYTHING);
}

#[test]
fn more_can_be_left_out() {
    let project = setup();
    project.write(
        "evi.toml",
        "[build]\nexclude = [\"*.story.luau\", \"src/shared/debug\"]\n",
    );
    assert_eq!(words(&project, &[]), ["button", "vide"]);
    assert_eq!(words(&project, &["--local"]), EVERYTHING);
}

#[test]
fn an_exclamation_mark_brings_something_back() {
    let project = setup();
    // The folder has to stay for the panel, but not the code in its init.luau.
    project.write(
        "evi.toml",
        "[build]\nexclude = [\"src/shared\", \"!src/shared/debug/Panel.luau\"]\n",
    );
    assert_eq!(words(&project, &[]), ["panel", "vide"]);
    let place = std::fs::File::open(project.path("build/game.rbxl")).expect("place");
    let place = rbx_binary::from_reader(place).expect("a place");
    let panel = place.descendants().find(|child| child.name == "Panel");
    let panel = panel.expect("panel").referent();
    assert_eq!(
        place.full_path_of(panel, "."),
        "ReplicatedStorage.Shared.debug.Panel"
    );
    let debug = place.descendants().find(|child| child.name == "debug");
    assert_eq!(debug.expect("debug").class, "Folder");

    project.write("evi.toml", "[build]\nexclude = [\"!DevPackages\"]\n");
    assert_eq!(words(&project, &[]), EVERYTHING);
    project.write(
        "evi.toml",
        "[build]\nexclude = [\"!DevPackages/Labs.lua\", \"src\"]\n",
    );
    assert_eq!(words(&project, &[]), ["labs", "vide"]);
}

#[test]
fn mistakes_stop_the_build() {
    let project = setup();
    for (config, message) in [
        ("exclude = [\"src/{a\"]", "invalid glob \"src/{a\""),
        ("excludes = [\"src\"]", "unknown field `excludes`"),
    ] {
        project.write("evi.toml", format!("[build]\n{config}\n"));
        let output = project.run(&["build"]);
        assert!(!output.status.success());
        assert!(text(&output).contains(message), "{}", text(&output));
    }
}
