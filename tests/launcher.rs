//! The launcher in the home folder, which editors use to start evi.
#![cfg(unix)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn evi(program: impl AsRef<Path>, home: &Path, args: &[&str]) -> Output {
    Command::new(program.as_ref())
        .args(args)
        .current_dir(home)
        .env("HOME", home)
        .env_remove("EVI_SKIP_LAUNCHER")
        .stdin(Stdio::null())
        .output()
        .expect("run evi")
}

#[test]
fn every_command_but_lsp_updates_the_launcher() {
    let built = env!("CARGO_BIN_EXE_evi");
    let home = std::env::temp_dir().join(format!("evi-launcher-home-{}", std::process::id()));
    let _ = fs::remove_dir_all(&home);
    fs::create_dir_all(&home).unwrap();
    let launcher = home.join(".evi/evi");

    evi(built, &home, &["lsp"]);
    assert!(!launcher.exists());

    for args in [
        &[][..],
        &["--version"],
        &["init"],
        &["tool", "stylua", "--version"],
    ] {
        let _ = fs::remove_file(&launcher);
        evi(built, &home, args);
        assert!(launcher.exists(), "evi {args:?}");
    }

    let direct = evi(built, &home, &["--version"]);
    let launched = evi(&launcher, &home, &["--version"]);
    assert!(launched.status.success());
    assert_eq!(launched.stdout, direct.stdout);

    let settings = fs::read_to_string(home.join(".vscode/settings.json")).unwrap();
    let settings: serde_json::Value = serde_json::from_str(&settings).unwrap();
    assert_eq!(settings["luau-lsp.server.path"], "~/.evi/evi");

    fs::remove_dir_all(&home).unwrap();
}
