//! Asset files from the project folder to the game, without Roblox: every test
//! runs the evi binary on a temporary project and has no API key.

mod common;

use std::env;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use common::*;

/// Stops `evi dev` even when the test fails.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(20) {
        if check() {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!("{what} did not happen");
}

/// The hash that evi.lock knows a file by.
fn lock_for(project: &Project, name: &str, id: u64) {
    let hash = blake3_hex(&fs::read(project.path(name)).expect("asset"));
    let lock = project.read("evi.lock");
    let lock = if lock.is_empty() {
        "version = 1\n\n[assets.\"group:7\"]\n".to_string()
    } else {
        lock
    };
    project.write("evi.lock", format!("{lock}{hash} = {id}\n"));
}

fn blake3_hex(data: &[u8]) -> String {
    asphalt::hash::Hash::new_from_bytes(data).to_string()
}

#[test]
fn a_new_file_has_a_value_without_a_key() {
    let project = Project::new();
    project.write("assets/ui/coin.png", PNG);
    project.write("assets/Logo.SVG", SVG);
    project.write("assets/notes.txt", "not an asset");
    project.succeed(&["build", "--local"]);

    let module = project.read(MODULE);
    assert!(module.contains("coin = \"rbxasset://evi/"), "{module}");
    assert!(module.contains("Logo = \"rbxasset://evi/"), "{module}");
    assert!(!module.contains("notes"), "{module}");
    // evi's own file must not fail evi's own checks.
    let fmt = project.run(&["fmt", "--check"]);
    assert!(fmt.status.success(), "{}", text(&fmt));
    assert!(project.read(".gitignore").contains(MODULE));
}

#[test]
fn a_published_build_only_has_ids() {
    let project = Project::new();
    project.write("assets/coin.png", PNG);

    let refused = project.run(&["build", "-o", "build/game.rbxlx"]);
    assert!(!refused.status.success());
    assert!(text(&refused).contains("coin.png"), "{}", text(&refused));
    assert!(!project.path("build/game.rbxlx").exists());

    project.succeed(&["build", "--local", "-o", "build/local.rbxlx"]);
    assert!(
        project
            .read("build/local.rbxlx")
            .contains("rbxasset://evi/")
    );

    lock_for(&project, "assets/coin.png", 12345);
    project.succeed(&["build", "-o", "build/game.rbxlx"]);
    let place = project.read("build/game.rbxlx");
    assert!(place.contains("rbxassetid://12345"));
    assert!(!place.contains("rbxasset://evi/"));

    // A changed file is a new asset, even though the old one is uploaded.
    project.write("assets/coin.png", [PNG, b"changed"].concat());
    assert!(!project.run(&["build"]).status.success());
}

#[test]
fn renames_deletes_and_clashes_are_noticed() {
    let project = Project::new();
    project.write("assets/coin.png", PNG);
    lock_for(&project, "assets/coin.png", 12345);
    project.succeed(&["build", "--local"]);

    fs::rename(
        project.path("assets/coin.png"),
        project.path("assets/gold.png"),
    )
    .expect("rename");
    project.succeed(&["build", "--local"]);
    let module = project.read(MODULE);
    assert!(module.contains("gold = \""), "{module}");
    assert!(!module.contains("coin"), "{module}");

    project.write("assets/gold.ogg", "sound");
    let clash = project.run(&["build", "--local"]);
    assert!(!clash.status.success());
    let message = text(&clash);
    assert!(
        message.contains("gold.png") && message.contains("gold.ogg"),
        "{message}"
    );
}

/// Assets and IDs come from the same module, with types in both solvers.
#[test]
fn one_module_names_everything() {
    let project = Project::new();
    project.write("assets/ui/coin.png", PNG);
    lock_for(&project, "assets/ui/coin.png", 12345);
    let config = project.read("evi.toml");
    // With Rustudio as the Studio, an uploaded file would stay local.
    let config = format!(
        "{config}extensions = true\n\n[studio]\nbin = \"RobloxStudioBeta.exe\"\n\n[rbx]\nuniverse = 5\n\
         creator = {{ type = \"group\", id = 7 }}\ntypescript = true\n\n\
         [rbx.products.pouch]\nname = \"Pouch\"\nprice = 49\nid = 11\n"
    );
    let good = "--!strict\nlocal Roblox = require(\"./roblox\")\n\n\
                local image: string = Roblox.assets.ui[\"coin.png\"]\n\
                local product: Roblox.DeveloperProduct = Roblox.products.pouch\n\n\
                return { image, product.Name }\n";
    for solver in ["new", "old"] {
        project.write(
            "evi.toml",
            format!("{config}\n[analyze]\nsolver = \"{solver}\"\n"),
        );
        project.write("src/shared/Use.luau", good);
        project.succeed(&["check"]);
        project.write(
            "src/shared/Use.luau",
            good.replace("assets.ui", "assets.iu"),
        );
        let typo = project.run(&["analyze"]);
        assert!(!typo.status.success(), "{solver}");
        assert!(text(&typo).contains("iu"), "{solver}: {}", text(&typo));
    }

    let module = project.read(MODULE);
    assert!(
        module.contains("[\"coin.png\"] = \"rbxassetid://12345\""),
        "{module}"
    );
    assert!(module.contains("Id = 11"), "{module}");
    let types = project.read("src/shared/roblox.d.ts");
    assert!(types.contains("\"coin.png\": string;"), "{types}");
    assert!(types.contains("pouch: roblox.DeveloperProduct;"), "{types}");
}

#[test]
fn more_folders_have_a_table_each() {
    let project = Project::empty();
    project.write(
        "evi.toml",
        "[rbx]\noutput = \"src/ids.luau\"\n\n[rbx.assets.inputs.icons]\npath = \"art/icons\"\n\
         existing = { robux = 5 }\n\n[rbx.assets.inputs.sounds]\npath = \"sfx/**/*.ogg\"\n",
    );
    project.write("art/icons/ui/coin.png", PNG);
    project.write("sfx/hit.ogg", "sound");
    project.succeed(&["analyze"]);
    let module = project.read("src/ids.luau");
    let icons = module.find("\t\ticons = {").expect("icons");
    let sounds = module.find("\t\tsounds = {").expect("sounds");
    for (name, table) in [
        ("robux = \"rbxassetid://5\"", icons..sounds),
        ("coin = \"rbxasset://", icons..sounds),
        ("hit = \"rbxasset://", sounds..module.len()),
    ] {
        assert!(module[table].contains(name), "{name}: {module}");
    }
}

/// Ignoring the section would quietly take every asset out of the game.
#[test]
fn an_old_assets_section_says_what_to_write() {
    let project = Project::new();
    project.write("assets/coin.png", PNG);
    lock_for(&project, "assets/coin.png", 12345);
    let lock = project.read("evi.lock");
    project.write(
        "evi.toml",
        "[assets]\npath = \"assets\"\nextensions = true\n\n\
         [rbx]\ncreator = { type = \"group\", id = 7 }\n",
    );
    let output = project.run(&["build"]);
    assert!(!output.status.success());
    let message = text(&output);
    assert!(
        message.contains("  [rbx.assets]\n  extensions = true\n  path = \"assets\"\n"),
        "{message}"
    );

    project.write(
        "evi.toml",
        "[rbx]\ncreator = { type = \"group\", id = 7 }\n\n\
         [rbx.assets]\nextensions = true\npath = \"assets\"\n",
    );
    project.succeed(&["build"]);
    project.succeed(&["rbx", "check"]);
    assert_eq!(project.read("evi.lock"), lock);
}

#[test]
fn dev_follows_the_assets_folder() {
    let project = Project::new();
    project.write("assets/coin.png", PNG);
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("free port")
        .port()
        .to_string();
    let _dev = Running(
        project
            .command(&["dev", "--no-open", "--port", &port])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("evi dev starts"),
    );

    wait_for("the first asset", || project.read(MODULE).contains("coin"));
    assert!(project.local_copy("coin").starts_with(b"\x89PNG"));

    project.write("assets/icons/sword.svg", SVG);
    wait_for("the new asset", || project.read(MODULE).contains("sword"));
    assert!(
        project.local_copy("sword").starts_with(b"\x89PNG"),
        "SVGs are drawn"
    );

    fs::remove_file(project.path("assets/coin.png")).expect("delete");
    wait_for("the deletion", || !project.read(MODULE).contains("coin"));

    // Neither a mistake nor another folder needs a restart.
    let config = project.read("evi.toml");
    project.write("evi.toml", "[rbx");
    thread::sleep(Duration::from_millis(1500));
    assert!(project.read(MODULE).contains("sword"));
    project.write("art/gem.png", PNG);
    project.write(
        "evi.toml",
        format!("{config}path = \"art\"\n[rbx.products.pouch]\nname = \"Pouch\"\nprice = 49\n"),
    );
    wait_for("the new settings", || {
        let module = project.read(MODULE);
        module.contains("gem") && module.contains("Price = 49") && !module.contains("sword")
    });
    project.write("evi.toml", config);
    wait_for("the old settings", || {
        project.read(MODULE).contains("sword")
    });

    // As if a teammate's upload was pulled.
    lock_for(&project, "assets/icons/sword.svg", 777);
    let rustudio_is_the_studio = cfg!(target_os = "linux") && find_rustudio().is_some();
    if !rustudio_is_the_studio {
        wait_for("the ID", || {
            project.read(MODULE).contains("rbxassetid://777")
        });
    }
}

/// Rustudio stands in for Studio here: it loads the same `rbxasset://` paths.
#[test]
fn rustudio_loads_local_assets() {
    if find_rustudio().is_none() {
        assert!(
            env::var_os("EVI_REQUIRE_RUSTUDIO").is_none_or(|value| value != "1"),
            "EVI_REQUIRE_RUSTUDIO=1 but Rustudio was not found (set EVI_RUSTUDIO)"
        );
        eprintln!("skipping: Rustudio not found (set EVI_RUSTUDIO or put it on PATH)");
        return;
    }
    let project = Project::new();
    project.write("assets/ui/coin.png", PNG);
    project.write("assets/ui/logo.svg", SVG);
    project.write(
        "load.luau",
        "local assets = require(game:GetService(\"ReplicatedStorage\").Shared.roblox).assets\n\
         local AssetService = game:GetService(\"AssetService\")\n\
         for name, uri in assets.ui do\n\
         \tlocal image = AssetService:CreateEditableImageAsync(Content.fromUri(uri))\n\
         \tprint(name, image.Size)\n\
         end\n",
    );
    let output = project.run(&["run", "load.luau"]);
    let printed = text(&output);
    assert!(output.status.success(), "{printed}");
    assert!(printed.contains("coin 2, 1"), "{printed}");
    assert!(printed.contains("logo 4, 3"), "{printed}");
}

fn find_rustudio() -> Option<PathBuf> {
    if let Some(bin) = env::var_os("EVI_RUSTUDIO").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(bin));
    }
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(format!("rustudio{}", env::consts::EXE_SUFFIX)))
        .find(|candidate| Path::is_file(candidate))
}
