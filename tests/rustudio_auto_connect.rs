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

use std::env;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const SYNC_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a change gets to arrive when the test expects it not to.
const QUIET_PERIOD: Duration = Duration::from_secs(8);

fn find_rustudio() -> Option<PathBuf> {
    if let Some(bin) = env::var_os("EVI_RUSTUDIO").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(bin));
    }
    let exe = if cfg!(windows) {
        "rustudio.exe"
    } else {
        "rustudio"
    };
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(exe))
        .find(|candidate| candidate.is_file())
}

/// Rustudio, or `None` after printing why the test is skipped.
fn rustudio_or_skip(test: &str) -> Option<PathBuf> {
    match find_rustudio() {
        Some(path) => Some(path),
        None if env::var_os("EVI_REQUIRE_RUSTUDIO").is_some_and(|v| v == "1") => {
            panic!("EVI_REQUIRE_RUSTUDIO=1 but Rustudio was not found (set EVI_RUSTUDIO)")
        }
        None => {
            eprintln!("skipping {test}: Rustudio not found (set EVI_RUSTUDIO or put it on PATH)");
            None
        }
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .expect("free port")
}

fn wait_until<T>(timeout: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
    let started = Instant::now();
    while started.elapsed() < timeout {
        if let Some(value) = check() {
            return Some(value);
        }
        thread::sleep(Duration::from_millis(250));
    }
    None
}

/// A minimal MCP client for the HTTP endpoint of one Rustudio window.
struct Mcp {
    port: u16,
    token: String,
}

impl Mcp {
    fn post(&self, body: &Value) -> Option<Value> {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).ok()?;
        stream
            .set_read_timeout(Some(Duration::from_secs(60)))
            .ok()?;
        let body = body.to_string();
        write!(
            stream,
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nAccept: application/json, text/event-stream\r\n\
             Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.port,
            self.token,
            body.len()
        )
        .ok()?;
        let mut raw = String::new();
        stream.read_to_string(&mut raw).ok()?;
        let (_, body) = raw.split_once("\r\n\r\n")?;
        serde_json::from_str(body).ok()
    }

    /// Calls a tool and returns its text result, parsed as JSON when it is.
    fn call(&self, tool: &str, arguments: Value) -> Option<Value> {
        let reply = self.post(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": tool, "arguments": arguments },
        }))?;
        let text = reply["result"]["content"][0]["text"].as_str()?;
        Some(serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.to_string())))
    }

    /// Runs Luau in the edit DataModel and returns its first return value.
    fn eval(&self, code: &str) -> Option<Value> {
        let result = self.call("run_luau", json!({ "code": code }))?;
        Some(result["returned"].get(0).cloned().unwrap_or(Value::Null))
    }
}

/// One `evi dev` session that opens a temporary project in Rustudio.
/// Dropping it stops evi and the Rustudio it launched.
struct DevSession {
    root: PathBuf,
    evi: Child,
    mcp: Mcp,
}

impl DevSession {
    fn start(rustudio: &Path, auto_open: &str, auto_connect: bool) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default();
        let root = env::temp_dir().join(format!(
            "evi-rustudio-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let project = root.join("project");
        fs::create_dir_all(project.join("src")).expect("project dir");
        fs::create_dir_all(root.join("sessions")).expect("sessions dir");
        fs::create_dir_all(root.join("state")).expect("state dir");

        let plugin = root.join("EviPlugin.rbxm");
        build_plugin(&plugin);

        fs::write(
            project.join("default.project.json"),
            r#"{ "name": "auto-connect", "tree": { "$className": "DataModel",
                 "ReplicatedStorage": { "Shared": { "$path": "src" } } } }"#,
        )
        .expect("project file");
        fs::create_dir_all(project.join("assets")).expect("assets dir");
        fs::create_dir_all(root.join("content")).expect("content dir");
        fs::write(project.join("src").join("Marker.luau"), "return \"v1\"\n").expect("module");

        let rustudio_args = [
            "--no-render",
            "--no-ui",
            "--plugin",
            &plugin.display().to_string(),
            // A run that is left behind ends by itself.
            "--seconds",
            "180",
        ]
        .iter()
        .map(|arg| format!("{arg:?}"))
        .collect::<Vec<_>>()
        .join(", ");
        fs::write(
            project.join("evi.toml"),
            format!(
                "[project]\nbuild_output = \"build/game.rbxl\"\n\n\
                 [studio]\nauto_open = {auto_open}\nauto_connect = {auto_connect}\n\
                 bin = {:?}\nargs = [{rustudio_args}]\n\n\
                 [rbx]\noutput = \"src/roblox.luau\"\nassets.path = \"assets\"\n\n\
                 [bridge]\nlisten_port = {}\n",
                rustudio.display().to_string(),
                free_port(),
            ),
        )
        .expect("evi.toml");

        let mcp_port = free_port();
        let token = format!("evi-test-{nanos:x}");
        let mcp_settings = root.join("mcp.json");
        fs::write(
            &mcp_settings,
            json!({ "enabled": true, "port": mcp_port, "token": token, "require_token": true })
                .to_string(),
        )
        .expect("mcp settings");

        let log = fs::File::create(root.join("evi-dev.log")).expect("log file");
        let evi = Command::new(env!("CARGO_BIN_EXE_evi"))
            .env("EVI_SKIP_LAUNCHER", "1")
            .args(["-v", "dev"])
            .current_dir(&project)
            // Keep evi's launch tickets out of the user's runtime dir.
            .env("XDG_RUNTIME_DIR", root.join("state"))
            .env("RUSTUDIO_MCP", mcp_port.to_string())
            .env("RUSTUDIO_MCP_SETTINGS", &mcp_settings)
            .env("RUSTUDIO_MCP_SESSIONS", root.join("sessions"))
            .env("RUSTUDIO_NO_UPDATE_CHECK", "1")
            .env("RUSTUDIO_CONTENT_DIR", root.join("content"))
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("log file"))
            .stderr(log)
            .spawn()
            .expect("start evi dev");

        let session = Self {
            root,
            evi,
            mcp: Mcp {
                port: mcp_port,
                token,
            },
        };
        wait_until(SYNC_TIMEOUT, || session.mcp.eval("return 1"))
            .expect("Rustudio opened by evi dev never answered over MCP");
        session
    }

    fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    /// The module's Source, `Some(Value::Null)` when it doesn't exist, or
    /// `None` when Rustudio didn't answer.
    fn module_source(&self, name: &str) -> Option<Value> {
        self.mcp.eval(&format!(
            "local m = game.ReplicatedStorage.Shared:FindFirstChild({name:?}) \
             return m and m.Source"
        ))
    }

    /// Whether a line of Rustudio's Output contains `needle`.
    fn output_contains(&self, needle: &str) -> bool {
        self.mcp
            .call("read_output", json!({}))
            .and_then(|output| output["lines"].as_array().cloned())
            .is_some_and(|lines| {
                lines
                    .iter()
                    .any(|line| line["text"].as_str().is_some_and(|t| t.contains(needle)))
            })
    }

    fn plugin_loaded(&self) -> bool {
        self.mcp
            .call("list_plugins", json!({}))
            .is_some_and(|plugins| plugins.to_string().contains("EviPlugin"))
    }
}

impl Drop for DevSession {
    fn drop(&mut self) {
        let _ = self.evi.kill();
        let _ = self.evi.wait();
        if thread::panicking() {
            if let Ok(log) = fs::read_to_string(self.root.join("evi-dev.log")) {
                eprintln!("--- evi dev log ---\n{log}");
            }
        }
        // evi doesn't own the Studio it launches, so stop Rustudio by its pid.
        if let Ok(entries) = fs::read_dir(self.root.join("sessions")) {
            for entry in entries.flatten() {
                let pid = fs::read_to_string(entry.path())
                    .ok()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .and_then(|session| session["pid"].as_u64());
                if let Some(pid) = pid {
                    kill(pid);
                }
            }
        }
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn kill(pid: u64) {
    if cfg!(windows) {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/F"])
            .output();
    } else {
        let _ = Command::new("kill").arg(pid.to_string()).output();
    }
}

/// A 1x1 red PNG.
const RED_PIXEL: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1f, 0x15, 0xc4,
    0x89, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x00, 0x05, 0x00, 0x01, 0xff, 0x89, 0x99, 0x3d, 0x1d, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45,
    0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// Builds evi's Rojo plugin from the vendored source, as `rojo plugin install`
/// would package it.
fn build_plugin(out: &Path) {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let status = Command::new(env!("CARGO_BIN_EXE_evi"))
        .env("EVI_SKIP_LAUNCHER", "1")
        .args(["tool", "rojo", "build"])
        .arg(manifest.join("vendor/rojo/plugin.project.json"))
        .arg("-o")
        .arg(out)
        .stdout(Stdio::null())
        .status()
        .expect("run evi tool rojo build");
    assert!(status.success(), "building evi's plugin failed");
}

#[test]
fn launched_rustudio_auto_connects_and_syncs_both_ways() {
    let Some(rustudio) = rustudio_or_skip("launched_rustudio_auto_connects_and_syncs_both_ways")
    else {
        return;
    };
    let session = DevSession::start(&rustudio, "true", true);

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
        let fresh = session.module_source("Fresh")?;
        let marker = session.module_source("Marker")?;
        let synced = fresh.as_str()?.contains("fresh") && marker.as_str()?.contains("v2");
        synced.then_some(())
    })
    .expect("changes on disk never reached the place: the plugin did not auto-connect");

    // An image dropped into assets/ is ready to use in the open place, with no
    // key and no upload.
    fs::write(session.project().join("assets").join("icon.png"), RED_PIXEL).expect("new asset");
    let assets = wait_until(SYNC_TIMEOUT, || {
        let source = session.module_source("assets")?;
        let source = source.as_str()?;
        source.contains("icon").then(|| source.to_string())
    })
    .expect("an image added to assets/ never reached the open place");
    let (_, file) = assets
        .split_once("rbxasset://")
        .unwrap_or_else(|| panic!("no local path in the assets module: {assets}"));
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
    let session = DevSession::start(&rustudio, "true", false);
    wait_until(SYNC_TIMEOUT, || session.plugin_loaded().then_some(()))
        .expect("evi's plugin never loaded in Rustudio");

    fs::write(
        session.project().join("src").join("Fresh.luau"),
        "return \"fresh\"\n",
    )
    .expect("new module");
    thread::sleep(QUIET_PERIOD);
    assert_eq!(
        session.module_source("Fresh"),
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
    let session = DevSession::start(&rustudio, "1234567890", true);
    wait_until(SYNC_TIMEOUT, || {
        session
            .output_contains("Starting evi DataModel syncback watcher")
            .then_some(())
    })
    .expect("evi's plugin never connected to evi dev");
    let log = fs::read_to_string(session.root.join("evi-dev.log")).expect("log");
    assert!(log.contains("opening the local place instead"), "{log}");
}
