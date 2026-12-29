//! A temporary project to run the evi binary in, without an API key.
#![allow(dead_code)] // Every test file uses its own share of this.

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU32, Ordering};

/// A 2x1 image with one red and one blue pixel.
pub const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x7b, 0x40, 0xe8,
    0xdd, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0x00, 0x04,
    0xff, 0x01, 0x07, 0x00, 0x01, 0xff, 0xe2, 0x23, 0x9e, 0x59, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];
pub const SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"4\" height=\"3\">\
                   <rect width=\"4\" height=\"3\" fill=\"red\"/></svg>\n";
pub const MODULE: &str = "src/shared/roblox.luau";

pub struct Project {
    pub root: PathBuf,
}

impl Project {
    /// A project fresh out of `evi init`.
    pub fn new() -> Self {
        let project = Self::empty();
        project.succeed(&["init"]);
        project
    }

    pub fn empty() -> Self {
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

    pub fn path(&self, path: &str) -> PathBuf {
        self.root.join("game").join(path)
    }

    pub fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
        let path = self.path(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("parent dir");
        fs::write(path, contents).expect("write file");
    }

    pub fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap_or_default()
    }

    pub fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_evi"));
        command
            .args(args)
            .current_dir(self.root.join("game"))
            .env("RUSTUDIO_CONTENT_DIR", self.root.join("content"))
            .env("XDG_CACHE_HOME", self.root.join("cache"))
            .env("NO_COLOR", "1")
            .env("EVI_SKIP_LAUNCHER", "1")
            .env_remove("ROBLOX_API_KEY")
            .env_remove("ASPHALT_API_KEY");
        command
    }

    pub fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().expect("evi runs")
    }

    pub fn succeed(&self, args: &[&str]) {
        let output = self.run(args);
        assert!(output.status.success(), "evi {args:?}: {}", text(&output));
    }

    /// The file in the content folder that a `rbxasset://` value points at.
    pub fn local_copy(&self, name: &str) -> Vec<u8> {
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

/// The URI that VS Code has for a file in the temp dir, which doesn't have to exist.
pub fn uri(path: &Path) -> String {
    if cfg!(windows) {
        let path = path.display().to_string().replace('\\', "/");
        let (drive, rest) = path.split_once(':').expect("drive");
        return format!("file:///{}%3A{rest}", drive.to_ascii_lowercase());
    }
    let root = env::temp_dir();
    let real = root.canonicalize().expect("temp dir");
    let path = path.strip_prefix(&root).expect("path in temp dir");
    let path: PathBuf = real.join(path).components().collect();
    format!("file://{}", path.display())
}

pub fn text(output: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}
