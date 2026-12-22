//! `evi rbx` against a stand-in for Roblox. Nothing here reaches the real one.

mod common;
#[path = "common/roblox.rs"]
mod roblox;

use std::fs;
use std::process::Output;

use common::*;
use roblox::*;

const KEY: &str = "test-key";

/// A group's game with an image, a sound, and a drawing.
fn game() -> Project {
    let project = Project::new();
    let config = project.read("evi.toml").replace("# [rbx]", "[rbx]");
    let config = format!(
        "{}\ncreator = {{ type = \"group\", id = 7 }}\n",
        without_creator(&config)
    );
    // With Rustudio as the Studio, uploaded files would stay local as well.
    let config = config.replace("[studio]", "[studio]\nbin = \"RobloxStudioBeta.exe\"");
    project.write("evi.toml", config);
    project.write("assets/ui/coin.png", PNG);
    project.write("assets/hit.ogg", b"OggS not really");
    project.write("assets/star.svg", SVG);
    project
}

/// evi.toml ending with an [rbx] that has nothing in it.
fn without_creator(config: &str) -> String {
    let end = config.find("[rbx]").expect("template has [rbx]");
    format!("{}[rbx]", &config[..end])
}

fn sync(project: &Project, roblox: &Roblox) -> Output {
    project
        .command(&["rbx", "sync", "--yes"])
        .env("ROBLOX_API_KEY", KEY)
        .env("EVI_ROBLOX_TEST_SERVER", &roblox.url)
        .output()
        .expect("evi runs")
}

fn check(project: &Project) -> Output {
    project.run(&["rbx", "check"])
}

#[test]
fn sync_uploads_what_check_shows() {
    let project = game();
    project.write("assets/ui/coin_again.png", PNG);
    let roblox = Roblox::working();

    let output = check(&project);
    let shown = text(&output);
    assert_eq!(output.status.code(), Some(1), "{shown}");
    assert!(shown.contains("3 assets to upload to group 7"), "{shown}");
    assert!(shown.contains("assets/hit.ogg"), "{shown}");
    assert!(shown.contains("with 1 copy of it"), "{shown}");
    assert!(shown.contains("1 sound counts toward"), "{shown}");
    assert!(
        project.read("evi.lock").is_empty(),
        "check wrote a lock file"
    );
    // The place can't be published yet.
    assert!(text(&project.run(&["build"])).contains("evi rbx sync"));

    let output = sync(&project, &roblox);
    assert!(output.status.success(), "{}", text(&output));
    assert!(
        text(&output).contains("uploaded 3 assets"),
        "{}",
        text(&output)
    );

    let mut uploads = roblox.uploads();
    uploads.sort_by_key(Request::file);
    let kinds: Vec<_> = uploads
        .iter()
        .map(|upload| (upload.file(), upload.json()["assetType"].clone()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("coin.png".to_string(), "Image".into()),
            ("hit.ogg".to_string(), "Audio".into()),
            ("star.svg".to_string(), "Image".into()),
        ]
    );
    for upload in &uploads {
        assert_eq!(upload.headers["x-api-key"], KEY);
        let context = &upload.json()["creationContext"];
        assert_eq!(context["creator"]["groupId"], "7");
        assert_eq!(context["expectedPrice"], 0, "an upload could cost Robux");
    }
    // Drawings go up as images.
    assert!(uploads[2].contains(b"image/png") && uploads[2].contains(b"\x89PNG"));
    assert!(!uploads[2].contains(b"<svg"));

    // Now everything has an ID, no key is needed and nothing is sent again.
    let module = project.read(MODULE);
    assert_eq!(module.matches("rbxassetid://10").count(), 4, "{module}");
    assert!(!module.contains("rbxasset://"), "{module}");
    project.succeed(&["rbx", "check"]);
    project.succeed(&["rbx", "sync"]);
    project.succeed(&["build"]);
    assert_eq!(roblox.uploads().len(), 3);
    assert!(!project.read("evi.lock").contains("uploading"));
}

#[test]
fn nothing_is_sent_without_a_yes_and_a_key() {
    let project = game();
    let roblox = Roblox::working();
    let run = |args: &[&str], key: &str| {
        let output = project
            .command(args)
            .env("EVI_ROBLOX_TEST_SERVER", &roblox.url)
            .env("ROBLOX_API_KEY", key)
            .output()
            .expect("evi runs");
        assert!(!output.status.success());
        text(&output)
    };
    // The tests have no terminal to ask in.
    assert!(run(&["rbx", "sync"], KEY).contains("--yes"));
    let shown = run(&["rbx", "sync", "--yes"], "");
    assert!(shown.contains("scope=asset%3AG7%3Aread%2Cwrite"), "{shown}");

    // The key only ever goes to Roblox, or to a test on this computer.
    let output = project
        .command(&["rbx", "sync", "--yes"])
        .env("EVI_ROBLOX_TEST_SERVER", "http://example.com")
        .env("ROBLOX_API_KEY", KEY)
        .output()
        .expect("evi runs");
    assert!(text(&output).contains("has to be on 127.0.0.1"));
    assert!(roblox.requests().is_empty());

    // A key in .env is found.
    project.write(".env", format!("OTHER=1\nROBLOX_API_KEY=\"{KEY}\"\n"));
    let output = project
        .command(&["rbx", "sync", "--yes"])
        .env("EVI_ROBLOX_TEST_SERVER", &roblox.url)
        .output()
        .expect("evi runs");
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(roblox.uploads()[0].headers["x-api-key"], KEY);
}

#[test]
fn a_file_that_roblox_refuses_does_not_stop_the_others() {
    let project = game();
    let roblox = Roblox::start(|request, before| {
        if request.is_upload() && request.file() == "hit.ogg" {
            return Response::new(400, r#"{"code":3,"message":"Audio is too long."}"#);
        }
        accept(request, before)
    });
    let output = sync(&project, &roblox);
    let shown = text(&output);
    assert!(!output.status.success(), "{shown}");
    assert!(shown.contains("Audio is too long"), "{shown}");
    assert!(shown.contains("uploaded 2 assets"), "{shown}");
    assert!(shown.contains("1 asset still to upload"), "{shown}");

    // The next sync only has the refused one left.
    let roblox = Roblox::working();
    assert!(sync(&project, &roblox).status.success());
    assert_eq!(roblox.uploads().len(), 1);
}

#[test]
fn a_key_that_does_not_work_stops_right_away() {
    let project = game();
    for index in 0..30 {
        project.write(&format!("assets/{index}.ogg"), format!("OggS {index}"));
    }
    let roblox = Roblox::start(|_, _| {
        Response::new(
            401,
            r#"{"errors":[{"code":0,"message":"Invalid API Key"}]}"#,
        )
    });
    let shown = text(&sync(&project, &roblox));
    assert!(
        shown.contains("doesn't accept the API key: Invalid API Key"),
        "{shown}"
    );
    assert!(!shown.contains(KEY), "the key was printed: {shown}");
    assert!(roblox.requests().len() <= 6, "{}", roblox.requests().len());
}

#[test]
fn an_upload_that_was_cut_off_is_not_uploaded_twice() {
    let project = game();
    // Roblox takes the files, and is then gone before it says what became of them.
    let roblox = Roblox::start(|request, before| {
        if request.is_upload() {
            accept(request, before)
        } else {
            Response::new(401, "")
        }
    });
    assert!(!sync(&project, &roblox).status.success());
    assert_eq!(roblox.uploads().len(), 3);
    let lock = project.read("evi.lock");
    assert_eq!(lock.matches("\"operations/op-").count(), 3, "{lock}");

    let roblox = Roblox::working();
    assert!(sync(&project, &roblox).status.success());
    assert_eq!(roblox.uploads().len(), 0, "uploaded again");
    let lock = project.read("evi.lock");
    assert_eq!(lock.matches(" = 100").count(), 3, "{lock}");

    // An upload that Roblox has forgotten starts over.
    fs::remove_file(project.path("evi.lock")).unwrap();
    project.write(
        "evi.lock",
        lock.replace("[assets.", "[uploading.")
            .replace(" = 1001", " = \"operations/gone\"")
            .replace(" = 1002", " = \"operations/gone\"")
            .replace(" = 1003", " = \"operations/gone\""),
    );
    let roblox = Roblox::working();
    assert!(sync(&project, &roblox).status.success());
    assert_eq!(roblox.uploads().len(), 3);
}

#[test]
fn sync_slows_down_when_roblox_asks() {
    let project = game();
    let roblox = Roblox::start(|request, before| {
        if before.is_empty() {
            let mut response = Response::new(429, r#"{"message":"Too many requests"}"#);
            response.headers.push(("retry-after", "1"));
            return response;
        }
        let before: Vec<_> = before[1..].to_vec();
        accept(request, &before)
    });
    let output = sync(&project, &roblox);
    assert!(output.status.success(), "{}", text(&output));
    assert_eq!(roblox.uploads().len(), 4);

    // Hours are too long to wait for.
    project.write("assets/late.ogg", "OggS late");
    let roblox = Roblox::start(|_, _| {
        let mut response = Response::new(429, r#"{"message":"Monthly limit reached"}"#);
        response.headers.push(("x-ratelimit-reset", "86400"));
        response
    });
    let shown = text(&sync(&project, &roblox));
    assert!(shown.contains("Monthly limit reached"), "{shown}");
    assert_eq!(roblox.requests().len(), 1);
}

#[test]
fn files_that_cannot_work_stop_everything_before_the_first_upload() {
    let project = game();
    project.write("assets/broken.png", "not an image");
    let roblox = Roblox::working();
    for output in [check(&project), sync(&project, &roblox)] {
        assert!(!output.status.success());
        assert!(
            text(&output).contains("assets/broken.png"),
            "{}",
            text(&output)
        );
    }
    assert!(roblox.requests().is_empty());
}

#[test]
fn check_and_sync_say_when_the_owner_is_missing_or_new() {
    let project = game();
    let roblox = Roblox::working();
    assert!(sync(&project, &roblox).status.success());

    // Another owner can't use the assets, so they all go up again.
    let config = project.read("evi.toml");
    project.write("evi.toml", config.replace("id = 7", "id = 8"));
    let shown = text(&check(&project));
    assert!(
        shown.contains("3 of them are on Roblox already, but for group 7"),
        "{shown}"
    );

    project.write("evi.toml", without_creator(&config));
    project.succeed(&["rbx", "check"]);
    project.write("assets/new.ogg", "OggS new");
    for output in [check(&project), sync(&project, &roblox)] {
        assert!(!output.status.success());
        assert!(text(&output).contains("creator = {"), "{}", text(&output));
    }
    assert_eq!(roblox.uploads().len(), 3);
}

#[test]
fn a_rejected_asset_keeps_its_id_and_is_pointed_out() {
    let project = game();
    let roblox = Roblox::start(|request, before| {
        match request.path.strip_prefix("/assets/v1/operations/op-") {
            Some(id) => finished(id, "Rejected"),
            None => accept(request, before),
        }
    });
    let shown = text(&sync(&project, &roblox));
    assert!(shown.contains("moderation rejected it"), "{shown}");
    // Sending the same file again would only get it rejected again.
    assert!(sync(&project, &roblox).status.success());
    assert_eq!(roblox.uploads().len(), 3);
}
