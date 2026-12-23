//! `evi sync` against a registry on this computer, and that the code of a game can use
//! the types of what it installs.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::thread;

use common::*;
use libwally::package_contents::PackageContents;

/// Types as packages have them. `Shape` can't show `Secret` to the outside.
const SHAPES: &str = "--!strict\n\
     type Secret = { hidden: boolean }\n\
     export type Point = { x: number, y: number }\n\
     export type Pair<A = Point, B = A> = { first: A, second: B }\n\
     export type Shape<Data = Secret> = { points: { Point }, data: Data }\n\
     export type Callback<Args... = ()> = (Args...) -> ()\n\n\
     return { origin = { x = 0, y = 0 } :: Point }\n";

/// Uses the types of another package, through a link of its own.
const SCENE: &str = "--!strict\n\
     local Shapes = require(script.Parent.Shapes)\n\
     export type Scene = { shapes: { Shapes.Shape<string> }, center: Shapes.Point }\n\n\
     return { center = Shapes.origin }\n";

const PLAIN: &str = "return { value = 1 }\n";

/// The parser that evi reads packages with doesn't know such attributes yet.
const NEWER: &str = "export type Before = number\n\
     @[deprecated { reason = \"old\" }]\n\
     local function old() end\n\
     export type After = string\n\n\
     return { old = old }\n";
const BROKEN: &str = "export type Fine = number\nexport type Lost = ?!\nreturn {}\n";

const PROJECT: &str = r#"{
  "name": "packages",
  "tree": {
    "$className": "DataModel",
    "ReplicatedStorage": {
      "Packages": { "$path": "Packages" },
      "DevPackages": { "$path": "DevPackages" },
      "Shared": { "$path": "src/shared" }
    },
    "ServerScriptService": {
      "ServerPackages": { "$path": "ServerPackages" }
    }
  }
}
"#;

const DEPENDENCIES: &str = r#"
[place]
shared-packages = "game.ReplicatedStorage.Packages"

[dependencies]
Shapes = "test/shapes@1.0.0"
Scene = "test/scene@1.0.0"
Plain = "test/plain@1.0.0"

[server-dependencies]
Admin = "test/admin@1.0.0"

[dev-dependencies]
Stories = "test/stories@1.0.0"
"#;

const USES_TYPES: &str = "--!strict\n\
     local ReplicatedStorage = game:GetService(\"ReplicatedStorage\")\n\
     local ServerScriptService = game:GetService(\"ServerScriptService\")\n\n\
     local Admin = require(ServerScriptService.ServerPackages.Admin)\n\
     local Scene = require(ReplicatedStorage.Packages.Scene)\n\
     local Shapes = require(ReplicatedStorage.Packages.Shapes)\n\
     local Stories = require(ReplicatedStorage.DevPackages.Stories)\n\n\
     local point: Shapes.Point = Shapes.origin\n\
     local pair: Shapes.Pair = { first = point, second = point }\n\
     local mixed: Shapes.Pair<number, string> = { first = 1, second = \"two\" }\n\
     local shape: Shapes.Shape<string> = { points = { point }, data = \"square\" }\n\
     local scene: Scene.Scene = { shapes = { shape }, center = Scene.center }\n\
     local rank: Admin.Rank = \"owner\"\n\
     local story: Stories.Story = { scene = point }\n\
     local callback: Shapes.Callback<number, string> = function(count: number, name: string)\n\
     \tprint(count, name)\n\
     end\n\n\
     return { pair, mixed, scene, rank, story, callback } :: { any }\n";

/// A project next to its own registry, with every package at 1.0.0.
fn project(dependencies: &str) -> Project {
    let project = Project::empty();
    let packages = project.root.join("packages");
    let mut archives = BTreeMap::new();
    let mut index = BTreeMap::new();
    for (name, realm, dependencies, module, source) in [
        ("shapes", "shared", "", "lib/init.luau", SHAPES),
        (
            "scene",
            "shared",
            "[dependencies]\nShapes = \"test/shapes@1.0.0\"\n",
            "init.lua",
            SCENE,
        ),
        ("plain", "shared", "", "init.luau", PLAIN),
        ("newer", "shared", "", "init.luau", NEWER),
        ("broken", "shared", "", "init.luau", BROKEN),
        (
            "admin",
            "server",
            "",
            "src/Admin.lua",
            "export type Rank = \"owner\" | \"player\"\nreturn {}\n",
        ),
        // Leads to another realm.
        (
            "stories",
            "dev",
            "[dependencies]\nShapes = \"test/shapes@1.0.0\"\n",
            "init.luau",
            "local Shapes = require(script.Parent.Shapes)\n\
             export type Story = { scene: Shapes.Point }\nreturn {}\n",
        ),
    ] {
        let dir = packages.join(name);
        fs::create_dir_all(dir.join(module).parent().unwrap()).unwrap();
        fs::write(dir.join(module), source).unwrap();
        // The module is only where the project file says, as in many packages.
        let root = module.trim_end_matches("/init.luau");
        if !module.starts_with("init.") {
            let tree =
                format!("{{ \"name\": \"{name}\", \"tree\": {{ \"$path\": \"{root}\" }} }}\n");
            fs::write(dir.join("default.project.json"), tree).unwrap();
        }
        let manifest = format!(
            "[package]\nname = \"test/{name}\"\nversion = \"1.0.0\"\n\
             registry = \"https://example.com/index\"\nrealm = \"{realm}\"\n\n{dependencies}"
        );
        fs::write(dir.join("wally.toml"), &manifest).unwrap();
        let archive = PackageContents::pack_from_path(&dir).unwrap();
        archives.insert(
            format!("/v1/package-contents/test/{name}/1.0.0"),
            archive.data().to_vec(),
        );
        let manifest: toml::Value = toml::from_str(&manifest).unwrap();
        index.insert(name, serde_json::to_string(&manifest).unwrap());
    }

    let url = serve(archives);
    let registry = project.root.join("index");
    fs::create_dir_all(registry.join("test")).unwrap();
    fs::write(
        registry.join("config.json"),
        format!("{{ \"api\": \"{url}\" }}"),
    )
    .unwrap();
    for (name, manifest) in index {
        fs::write(registry.join("test").join(name), manifest + "\n").unwrap();
    }
    git(&registry, &["init", "--quiet", "--initial-branch=main"]);
    git(&registry, &["add", "."]);
    git(
        &registry,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--quiet",
            "--message=index",
        ],
    );

    project.write("default.project.json", PROJECT);
    project.write(
        "wally.toml",
        format!(
            "[package]\nname = \"test/game\"\nversion = \"0.1.0\"\n\
             registry = \"file://{}\"\nrealm = \"shared\"\n{dependencies}",
            registry.display()
        ),
    );
    project
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .current_dir(dir)
        .args(args)
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?}");
}

/// Answers with the archive at the address that is asked for.
fn serve(archives: BTreeMap<String, Vec<u8>>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("free port");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let archives = Arc::new(archives);
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let archives = archives.clone();
            thread::spawn(move || answer(stream, &archives));
        }
    });
    url
}

fn answer(mut stream: TcpStream, archives: &BTreeMap<String, Vec<u8>>) -> Option<()> {
    let mut lines = BufReader::new(stream.try_clone().ok()?).lines();
    let request = lines.next()?.ok()?;
    while !lines.next()?.ok()?.is_empty() {}
    let archive = archives.get(request.split(' ').nth(1)?);
    let (status, body) = match archive {
        Some(archive) => ("200 OK", archive.as_slice()),
        None => ("404 Not Found", &b""[..]),
    };
    let head = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).ok()?;
    stream.write_all(body).ok()
}

#[track_caller]
fn analyzes(project: &Project, solver: &str) {
    project.write(
        "evi.toml",
        format!("[tools.luau_lsp]\nsolver = \"{solver}\"\n"),
    );
    project.succeed(&["analyze"]);
}

#[test]
fn installed_packages_have_types() {
    let project = project(DEPENDENCIES);
    project.write("src/shared/Uses.luau", USES_TYPES);
    // The second time around, everything is there already.
    for args in [&["sync"][..], &["sync"], &["sync", "--locked"]] {
        project.succeed(args);
        for solver in ["new", "old"] {
            analyzes(&project, solver);
        }
    }

    // They are more than names.
    project.write(
        "src/shared/Uses.luau",
        USES_TYPES.replace("first = 1,", "first = \"one\","),
    );
    let output = project.run(&["analyze"]);
    assert!(!output.status.success());
    assert!(text(&output).contains("TypeError"), "{}", text(&output));
}

#[test]
fn add_and_remove_keep_types() {
    let project = project("\n[dependencies]\nPlain = \"test/plain@1.0.0\"\n");
    project.succeed(&["add", "test/shapes", "--name", "Shapes"]);
    assert!(
        project
            .read("Packages/Shapes.lua")
            .contains("export type Point = Package.Point\n")
    );
    project.succeed(&["remove", "Plain"]);
    assert!(
        project
            .read("Packages/Shapes.lua")
            .contains("export type Point = Package.Point\n")
    );
}

#[test]
fn only_missing_types_are_worth_a_warning() {
    let project = project(
        "\n[dependencies]\nPlain = \"test/plain@1.0.0\"\n\
         Newer = \"test/newer@1.0.0\"\nBroken = \"test/broken@1.0.0\"\n",
    );
    let output = project.run(&["sync"]);
    let shown = text(&output);
    assert!(output.status.success(), "{shown}");
    assert_eq!(shown.matches("not available").count(), 1, "{shown}");
    assert!(shown.contains("test_broken@1.0.0"), "{shown}");

    let link = |name: &str| project.read(&format!("Packages/{name}.lua"));
    assert_eq!(
        link("Plain"),
        "return require(script.Parent._Index[\"test_plain@1.0.0\"][\"plain\"])\n"
    );
    assert!(link("Newer").contains("Package.Before\nexport type After = Package.After\n"));
    assert!(link("Broken").contains("export type Fine = Package.Fine\nreturn Package\n"));
}
