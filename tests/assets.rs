//! Asset files from the project folder to the game, without Roblox: every test
//! runs the evi binary on a temporary project and has no API key.

use std::env;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// A 2x1 image with one red and one blue pixel.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x7b, 0x40, 0xe8,
    0xdd, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0x00, 0x04,
    0xff, 0x01, 0x07, 0x00, 0x01, 0xff, 0xe2, 0x23, 0x9e, 0x59, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];
const SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"3\">\
                   <rect width=\"4\" height=\"3\" fill=\"red\"/></svg>\n";
const MODULE: &str = "src/shared/assets.luau";

struct Project {
    root: PathBuf,
}

impl Project {
    /// A project fresh out of `evi init`.
    fn new() -> Self {
        let project = Self::empty();
        project.succeed(&["init"]);
        project
    }

    fn empty() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = env::temp_dir().join(format!(
            "evi-assets-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(root.join("game")).expect("project dir");
        fs::create_dir_all(root.join("content")).expect("content dir");
        Self { root }
    }

    fn path(&self, path: &str) -> PathBuf {
        self.root.join("game").join(path)
    }

    fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
        fs::write(path, contents).expect("write file");
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap_or_default()
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_evi"));
        command
            .args(args)
            .current_dir(self.root.join("game"))
            .env("RUSTUDIO_CONTENT_DIR", self.root.join("content"))
            .env("NO_COLOR", "1")
            .env_remove("ROBLOX_API_KEY")
            .env_remove("ASPHALT_API_KEY");
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("evi runs")
    }

    fn succeed(&self, args: &[&str]) {
        let output = self.run(args);
        assert!(output.status.success(), "evi {args:?}: {}", text(&output));
    }

    /// The file in the content folder that a `rbxasset://` value points at.
    fn local_copy(&self, name: &str) -> Vec<u8> {
        let module = self.read(MODULE);
        let line = module
            .lines()
            .find(|line| line.trim_start().starts_with(&format!("{name} = ")))
            .unwrap_or_else(|| panic!("no {name} in {module}"));
        let path = line
            .split_once("rbxasset://")
            .and_then(|(_, rest)| rest.split_once('"'))
            .unwrap_or_else(|| panic!("{name} is not local: {line}"))
            .0;
        fs::read(self.root.join("content").join(path)).expect("local copy")
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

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
    project.succeed(&["sourcemap"]);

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
    project.succeed(&["sourcemap"]);

    fs::rename(
        project.path("assets/coin.png"),
        project.path("assets/gold.png"),
    )
    .expect("rename");
    project.succeed(&["sourcemap"]);
    let module = project.read(MODULE);
    assert!(module.contains("gold = \""), "{module}");
    assert!(!module.contains("coin"), "{module}");

    project.write("assets/gold.ogg", "sound");
    let clash = project.run(&["sourcemap"]);
    assert!(!clash.status.success());
    let message = text(&clash);
    assert!(
        message.contains("gold.png") && message.contains("gold.ogg"),
        "{message}"
    );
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

    // As if a teammate's upload was pulled.
    lock_for(&project, "assets/icons/sword.svg", 777);
    let rustudio_is_the_studio = cfg!(target_os = "linux") && find_rustudio().is_some();
    if !rustudio_is_the_studio {
        wait_for("the ID", || {
            project.read(MODULE).contains("rbxassetid://777")
        });
    }
}

#[test]
fn migrate_takes_over_asphalt() {
    let project = Project::empty();
    project.write("evi.toml", "[project]\nname = \"game\"\n");
    project.write("assets/svg/logo.svg", SVG.replace('\n', "\r\n"));
    project.write("assets/coin.png", PNG);
    project.write(
        "asphalt.toml",
        "[creator]\ntype = \"group\"\nid = 7\n[codegen]\nstyle = \"nested\"\n\
         [inputs.assets]\npath = \"assets/**/*\"\noutput_path = \"src/shared\"\n",
    );
    let entries: String = [("assets/coin.png", 1), ("assets/svg/logo.svg", 2)]
        .iter()
        .map(|(path, id)| {
            let hash = blake3_hex(&fs::read(project.path(path)).expect("asset"));
            format!("[inputs.assets.{hash}]\nasset_id = {id}\n")
        })
        .collect();
    project.write("asphalt.lock.toml", format!("version = 2\n{entries}"));
    project.succeed(&["migrate"]);

    // The same files with the line endings of any other computer.
    project.write("assets/svg/logo.svg", SVG);
    project.write(
        "default.project.json",
        "{\"name\":\"game\",\"tree\":{\"$path\":\"src\"}}",
    );
    project.succeed(&["build", "-o", "build/game.rbxmx"]);
    let place = project.read("build/game.rbxmx");
    assert!(place.contains("[\"coin.png\"] = \"rbxassetid://1\""));
    assert!(place.contains("[\"logo.svg\"] = \"rbxassetid://2\""));
    assert!(!project.run(&["migrate"]).status.success(), "only once");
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
        "local assets = require(game:GetService(\"ReplicatedStorage\").Shared.assets)\n\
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
