//! End-to-end check that `evi dev` auto-connects the Studio it launches, using
//! a headless Rustudio as the Studio.
//!
//! The tests build evi's Rojo plugin from `vendor/rojo`, start `evi dev` with
//! Rustudio as `studio.bin`, and drive the opened place through Rustudio's MCP
//! server to see what reached it.
//!
//! They need Rustudio, which evi doesn't install. They find it the way evi
//! does (`EVI_RUSTUDIO`, then `rustudio` on PATH) and skip with a note when it
//! is missing. Set `EVI_REQUIRE_RUSTUDIO=1` to make a missing Rustudio fail
//! instead, for CI machines that are meant to run them.

#[path = "common/studio.rs"]
mod studio;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use serde_json::Value;
use studio::{DevSession, SYNC_TIMEOUT, rustudio_or_skip, wait_until};

/// How long a change gets to arrive when the test expects it not to.
const QUIET_PERIOD: Duration = Duration::from_secs(8);

/// A 1x1 red PNG.
const RED_PIXEL: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

fn start(rustudio: &Path, auto_open: &str, auto_connect: bool) -> DevSession {
    let settings = format!("auto_open = {auto_open}\nauto_connect = {auto_connect}\n");
    let rest = "[rbx]\noutput = \"src/roblox.luau\"\nassets.path = \"assets\"\n";
    DevSession::start(rustudio, &settings, rest, |project| {
        fs::write(
            project.join("default.project.json"),
            r#"{ "name": "auto-connect", "tree": { "$className": "DataModel",
                 "ReplicatedStorage": { "Shared": { "$path": "src" } } } }"#,
        )
        .expect("project file");
        fs::create_dir_all(project.join("src")).expect("project dir");
        fs::create_dir_all(project.join("assets")).expect("assets dir");
        fs::write(project.join("src").join("Marker.luau"), "return \"v1\"\n").expect("module");
    })
}

/// The module's Source, `Some(Value::Null)` when it doesn't exist, or
/// `None` when Rustudio didn't answer.
fn module_source(session: &DevSession, name: &str) -> Option<Value> {
    session.mcp.eval(&format!(
        "local m = game.ReplicatedStorage.Shared:FindFirstChild({name:?}) \
         return m and m.Source"
    ))
}

#[test]
fn launched_rustudio_auto_connects_and_syncs_both_ways() {
    let Some(rustudio) = rustudio_or_skip("launched_rustudio_auto_connects_and_syncs_both_ways")
    else {
        return;
    };
    let session = start(&rustudio, "true", true);

    // Edits made before the plugin's first sync would wait on Rojo's
    // confirmation prompt, which nobody can answer headless. The plugin starts
    // evi's syncback watcher once that first sync is done.
    wait_until(SYNC_TIMEOUT, || {
        session
            .output_contains("Starting evi DataModel syncback watcher")
            .then_some(())
    })
    .expect("evi's plugin never connected to evi dev");

    // Disk to place: a new module and an edit to an existing one.
    let src = session.project().join("src");
    fs::write(src.join("Fresh.luau"), "return \"fresh\"\n").expect("new module");
    fs::write(src.join("Marker.luau"), "return \"v2\"\n").expect("edit module");
    wait_until(SYNC_TIMEOUT, || {
        let fresh = module_source(&session, "Fresh")?;
        let marker = module_source(&session, "Marker")?;
        let synced = fresh.as_str()?.contains("fresh") && marker.as_str()?.contains("v2");
        synced.then_some(())
    })
    .expect("changes on disk never reached the place: the plugin did not auto-connect");

    // An image dropped into assets/ is ready to use in the open place, with no
    // key and no upload.
    fs::write(session.project().join("assets").join("icon.png"), RED_PIXEL).expect("new asset");
    let module = wait_until(SYNC_TIMEOUT, || {
        let source = module_source(&session, "roblox")?;
        let source = source.as_str()?;
        source.contains("icon").then(|| source.to_string())
    })
    .expect("an image added to assets/ never reached the open place");
    let (_, file) = module
        .split_once("rbxasset://")
        .unwrap_or_else(|| panic!("no local path in the module: {module}"));
    let file = file.split('"').next().unwrap_or_default();
    assert!(
        session.root.join("content").join(file).is_file(),
        "{file} is not in the content folder"
    );

    // The plugin strips the launch stamp so it isn't saved or published.
    let stamp = session
        .mcp
        .eval("return workspace:GetAttribute(\"__EviLaunch\")")
        .expect("read stamp");
    assert!(stamp.is_null(), "launch stamp left in the place: {stamp}");

    // Place to disk: evi's syncback writes a module created in Studio.
    session
        .mcp
        .eval(
            "local m = Instance.new(\"ModuleScript\") m.Name = \"FromStudio\" \
             m.Source = \"return 42\" m.Parent = game.ReplicatedStorage.Shared",
        )
        .expect("create module in Rustudio");
    let synced_back = src.join("FromStudio.luau");
    let contents = wait_until(SYNC_TIMEOUT, || fs::read_to_string(&synced_back).ok())
        .expect("module created in the place never synced back to disk");
    assert!(
        contents.contains("return 42"),
        "unexpected syncback: {contents}"
    );
}

#[test]
fn without_auto_connect_the_plugin_stays_disconnected() {
    let Some(rustudio) = rustudio_or_skip("without_auto_connect_the_plugin_stays_disconnected")
    else {
        return;
    };
    let session = start(&rustudio, "true", false);
    wait_until(SYNC_TIMEOUT, || session.plugin_loaded().then_some(()))
        .expect("evi's plugin never loaded in Rustudio");

    fs::write(
        session.project().join("src").join("Fresh.luau"),
        "return \"fresh\"\n",
    )
    .expect("new module");
    thread::sleep(QUIET_PERIOD);
    assert_eq!(
        module_source(&session, "Fresh"),
        Some(Value::Null),
        "a place opened without a launch stamp synced anyway"
    );
}

/// Rustudio can't open places from Roblox, so evi builds, opens and connects the
/// local one instead.
#[test]
fn the_local_place_opens_when_the_one_on_roblox_cant() {
    let Some(rustudio) = rustudio_or_skip("the_local_place_opens_when_the_one_on_roblox_cant")
    else {
        return;
    };
    let session = start(&rustudio, "1234567890", true);
    wait_until(SYNC_TIMEOUT, || {
        session
            .output_contains("Starting evi DataModel syncback watcher")
            .then_some(())
    })
    .expect("evi's plugin never connected to evi dev");
    let log = fs::read_to_string(session.root.join("evi-dev.log")).expect("log");
    assert!(log.contains("opening the local place instead"), "{log}");
}
