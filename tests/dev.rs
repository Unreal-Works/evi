//! Which place `evi dev` opens in Studio, with a program that only writes down
//! its arguments as Studio.
#![cfg(unix)]

mod common;
#[path = "common/roblox.rs"]
mod roblox;

use std::fs;
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::process::Stdio;
use std::thread;
use std::time::{Duration, Instant};

use common::Project;
use roblox::{Response, Roblox};

/// Run `evi dev` until it opened a place. Returns the arguments that Studio got
/// and what evi said.
fn open(project: &Project, roblox: &Roblox) -> (String, String) {
    project.write(
        "default.project.json",
        r#"{ "name": "game", "tree": { "$className": "DataModel" } }"#,
    );
    project.write(
        "studio.sh",
        "#!/bin/sh\necho \"$@\" > args.part\nmv args.part args.txt\n",
    );
    let studio = project.path("studio.sh");
    fs::set_permissions(&studio, fs::Permissions::from_mode(0o755)).expect("executable");
    let port = TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("free port")
        .port();
    project.write(
        "evi.toml",
        format!(
            "[rbx]\nuniverse = 3\n\n[studio]\nauto_open = -1\nauto_connect = false\n\
             bin = {:?}\n\n[bridge]\nlisten_port = {port}\n",
            studio.display().to_string()
        ),
    );

    let log = fs::File::create(project.path("log.txt")).expect("log");
    let mut evi = project
        .command(&["dev"])
        .env("EVI_ROBLOX_TEST_SERVER", &roblox.url)
        .env("ROBLOX_API_KEY", "secret")
        .stdin(Stdio::null())
        .stdout(log.try_clone().expect("log"))
        .stderr(log)
        .spawn()
        .expect("evi runs");
    let started = Instant::now();
    while !project.path("args.txt").exists() && started.elapsed() < Duration::from_secs(20) {
        thread::sleep(Duration::from_millis(50));
    }
    let _ = evi.kill();
    let _ = evi.wait();
    (project.read("args.txt"), project.read("log.txt"))
}

#[test]
fn minus_one_opens_the_start_place_of_the_game() {
    let roblox = Roblox::start(|_, _| {
        Response::new(
            200,
            r#"{"id":3,"rootPlaceId":7,"isActive":false,"privacyType":"Private"}"#,
        )
    });
    let (args, log) = open(&Project::empty(), &roblox);
    assert_eq!(
        args.trim(),
        "--task EditPlace --placeId 7 --universeId 3",
        "{log}"
    );

    let requests = roblox.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].path, "/v1/universes/3");
    // Roblox refuses this to keys that aren't made for it.
    assert!(!requests[0].headers.contains_key("x-api-key"));
}

#[test]
fn the_local_place_opens_when_roblox_doesnt_know_the_game() {
    let answers = [
        (
            400,
            r#"{"errors":[{"code":1,"message":"The universe does not exist."}]}"#,
        ),
        (200, r#"{"id":0,"rootPlaceId":0}"#),
    ];
    for (status, body) in answers {
        let roblox = Roblox::start(move |_, _| Response::new(status, body));
        let project = Project::empty();
        let (args, log) = open(&project, &roblox);
        assert_eq!(
            args.trim(),
            "--task EditFile --localPlaceFile build/game.rbxl",
            "{log}"
        );
        assert!(project.path("build/game.rbxl").exists());
        assert!(
            log.contains("opening the local place instead")
                && log.contains("the start place of game 3"),
            "{log}"
        );
    }
}
