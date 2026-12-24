//! `evi sync` against a registry on this computer, and that the code of a game can use
//! the types of what it installs.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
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
    commit(&registry);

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

/// Commit everything in a repository.
fn commit(dir: &Path) {
    git(dir, &["add", "."]);
    git(
        dir,
        &[
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "--message=test",
        ],
    );
}

fn head(dir: &Path) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(["rev-parse", "HEAD"])
        .output()
        .expect("git runs");
    text(&output).trim().to_string()
}

/// A repository next to the project, and its URL.
fn repository(project: &Project, name: &str, files: &[(&str, &str)]) -> (PathBuf, String) {
    let dir = project.root.join("owner").join(name);
    fs::create_dir_all(&dir).unwrap();
    git(&dir, &["init", "--quiet", "--initial-branch=main"]);
    write_all(&dir, files);
    commit(&dir);
    let url = format!("file://{}", dir.display());
    (dir, url)
}

fn write_all(dir: &Path, files: &[(&str, &str)]) {
    for (path, contents) in files {
        let path = dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }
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
    project.write("evi.toml", format!("[analyze]\nsolver = \"{solver}\"\n"));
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

/// A package for Wally that is only on Git, and needs one from the registry.
const GADGET: &[(&str, &str)] = &[
    (
        "wally.toml",
        "[package]\nname = \"test/gadget\"\nversion = \"2.0.0\"\n\
         registry = \"https://example.com/index\"\nrealm = \"shared\"\n\n\
         [dependencies]\nShapes = \"test/shapes@1.0.0\"\n",
    ),
    // Without a name, and with a comment. Rojo is fine with both.
    (
        "default.project.json",
        "{ /* the package */ \"tree\": { \"$path\": \"lib\" } }\n",
    ),
    (
        "lib/init.luau",
        "local Shapes = require(script.Parent.Shapes)\n\
         export type Gadget = { at: Shapes.Point }\nreturn { origin = Shapes.origin }\n",
    ),
];

#[test]
fn installs_from_git_next_to_the_registry() {
    let project = project("\n[dependencies]\nPlain = \"test/plain@1.0.0\"\n");
    let (_, gadget) = repository(&project, "gadget", GADGET);
    // Not made for Wally, and in a folder.
    let (_, tools) = repository(
        &project,
        "My_Tools.lua",
        &[
            ("README.md", "tools"),
            (
                "packages/Timer/src/init.luau",
                "export type Timer = { time: number }\nreturn {}\n",
            ),
            ("packages/Timer/src/util.luau", "return {}\n"),
        ],
    );
    // What the game ignores has nothing to do with its packages.
    project.write(".gitignore", "util.luau\nlib\n");
    project.succeed(&["add", &gadget, "test/shapes", "--no-sync"]);
    project.succeed(&["add", "--dev", &tools, "--path", "packages/Timer/src"]);

    let manifest = project.read("wally.toml");
    assert!(manifest.contains(&format!(
        "[git-dependencies]\ngadget = {{ git = \"{gadget}\" }}\n"
    )));
    assert!(manifest.contains(&format!(
        "[git-dev-dependencies]\ntimer = {{ git = \"{tools}\", path = \"packages/Timer/src\" }}\n"
    )));
    assert!(project.path("Packages/Plain.lua").exists());
    assert!(
        project
            .path("DevPackages/_Index/owner_timer@0.0.0/timer/util.luau")
            .exists()
    );

    project.write(
        "default.project.json",
        PROJECT.replace(
            "    \"ServerScriptService\": {\n      \"ServerPackages\": { \"$path\": \"ServerPackages\" }\n    }",
            "    \"ServerScriptService\": {}",
        ),
    );
    project.write(
        "src/shared/Uses.luau",
        "--!strict\n\
         local Gadget = require(\"@gadget\")\n\
         local Shapes = require(\"@shapes\")\n\
         local Timer = require(\"@timer\")\n\n\
         local point: Shapes.Point = Gadget.origin\n\
         local gadget: Gadget.Gadget = { at = point }\n\
         local timer: Timer.Timer = { time = 1 }\n\n\
         return { gadget, timer } :: { any }\n",
    );
    for args in [&["sync"][..], &["sync", "--locked"], &["lock", "--check"]] {
        project.succeed(args);
        analyzes(&project, "new");
    }
    project.succeed(&["build", "-o", "game.rbxlx"]);
    let place = project.read("game.rbxlx");
    assert!(place.contains("gadget@2.0.0") && !place.contains("timer@0.0.0"));

    project.succeed(&["remove", &gadget]);
    project.succeed(&["remove", "--dev", "timer"]);
    assert!(!project.path("Packages/gadget.lua").exists());
    assert!(!project.read("evi.lock").contains("[git"));
}

#[test]
fn a_branch_stays_at_its_locked_commit() {
    let project = project("");
    let (dir, url) = repository(&project, "thing", &[("init.luau", "return 1\n")]);
    git(&dir, &["tag", "v1"]);
    let first = head(&dir);
    project.succeed(&["add", &url, "--rev", "main"]);
    let module = "Packages/_Index/owner_thing@0.0.0/thing/init.luau";
    assert_eq!(project.read(module), "return 1\n");
    assert!(
        project
            .read("evi.lock")
            .contains(&format!("[git.\"{url}\"]\nmain = \"{first}\"\n"))
    );

    fs::write(dir.join("init.luau"), "return 2\n").unwrap();
    commit(&dir);
    project.succeed(&["sync"]);
    assert_eq!(project.read(module), "return 1\n");
    // As on another computer.
    fs::remove_dir_all(project.root.join("cache")).unwrap();
    project.succeed(&["sync", "--locked"]);
    assert_eq!(project.read(module), "return 1\n");

    // Only what is asked for gets newer.
    project.succeed(&["lock", "-P", "test/plain"]);
    assert!(project.read("evi.lock").contains(&first));
    assert!(!project.run(&["lock", "-U", "--check"]).status.success());
    project.succeed(&["lock", "-P", "owner/thing"]);
    project.succeed(&["sync", "--locked"]);
    assert_eq!(project.read(module), "return 2\n");
    fs::write(dir.join("init.luau"), "return 3\n").unwrap();
    commit(&dir);
    project.succeed(&["lock", "-P", &url]);
    project.succeed(&["sync", "--locked"]);
    assert_eq!(project.read(module), "return 3\n");

    let manifest = project.read("wally.toml").replace("\"main\"", "\"v1\"");
    project.write("wally.toml", manifest);
    let output = project.run(&["sync", "--locked"]);
    assert!(!output.status.success());
    assert!(text(&output).contains("evi.lock is out of date"));
    project.succeed(&["sync"]);
    assert_eq!(project.read(module), "return 1\n");
}

#[test]
fn explains_why_a_repository_is_no_package() {
    let project = project("");
    let (_, url) = repository(
        &project,
        "game",
        &[
            (
                "default.project.json",
                "{ \"name\": \"game\", \"tree\": { \"$className\": \"DataModel\" } }\n",
            ),
            ("docs/index.md", "docs\n"),
        ],
    );
    let before = project.read("wally.toml");
    for (args, reason) in [
        (&[][..], "whole game"),
        (&["--path", "docs"], "it has no wally.toml"),
        (&["--path", "src"], "there is no folder \"src\""),
        (&["--rev", "v9"], "no tag, branch or commit \"v9\""),
    ] {
        let output = project.run(&[&["add", &url][..], args].concat());
        assert!(!output.status.success());
        assert!(text(&output).contains(reason), "{}", text(&output));
    }
    assert_eq!(project.read("wally.toml"), before);
}

#[test]
fn makes_a_missing_manifest() {
    let project = project("");
    let manifest = "[package]\nname = \"game/game\"\nversion = \"0.1.0\"\n\
                    registry = \"https://github.com/UpliftGames/wally-index\"\nrealm = \"shared\"\n";
    // The registry in a new manifest is on GitHub, so lead Git to the one here.
    project.write(
        "../home/.gitconfig",
        format!(
            "[url \"file://{}\"]\n\tinsteadOf = https://github.com/UpliftGames/wally-index\n",
            project.root.join("index").display()
        ),
    );
    let run = |args: &[&str]| {
        fs::remove_file(project.path("wally.toml")).ok();
        fs::remove_file(project.path("wally.lock")).ok();
        project
            .command(args)
            .env("HOME", project.root.join("home"))
            .output()
            .expect("evi runs")
    };

    for args in [&["sync"][..], &["install"], &["lock"]] {
        let output = run(args);
        assert!(output.status.success(), "{args:?}: {}", text(&output));
        assert_eq!(project.read("wally.toml"), manifest);
        assert!(project.path("wally.lock").exists());
    }
    for command in ["add", "install"] {
        let output = run(&[command, "test/shapes", "--dev"]);
        assert!(output.status.success(), "{command}: {}", text(&output));
        assert_eq!(
            project.read("wally.toml"),
            format!("{manifest}\n[dev-dependencies]\nshapes = \"test/shapes@1.0.0\"\n")
        );
        assert!(project.path("DevPackages/shapes.lua").exists());
    }

    // These have nothing to put in it, or only look.
    for args in [
        &["add", "test/nothing"][..],
        &["remove", "shapes"],
        &["sync", "--locked"],
        &["lock", "--check"],
    ] {
        assert!(!run(args).status.success(), "{args:?}");
        assert!(!project.path("wally.toml").exists(), "{args:?}");
    }
}
