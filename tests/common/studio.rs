//! `evi dev` with a headless Rustudio as its Studio, driven through Rustudio's MCP
//! server.
#![allow(dead_code)] // Every test file uses its own share of this.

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

pub const SYNC_TIMEOUT: Duration = Duration::from_secs(30);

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
pub fn rustudio_or_skip(test: &str) -> Option<PathBuf> {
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

pub fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .map(|addr| addr.port())
        .expect("free port")
}

pub fn wait_until<T>(timeout: Duration, mut check: impl FnMut() -> Option<T>) -> Option<T> {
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
pub struct Mcp {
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
    pub fn call(&self, tool: &str, arguments: Value) -> Option<Value> {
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
    pub fn eval(&self, code: &str) -> Option<Value> {
        let result = self.call("run_luau", json!({ "code": code }))?;
        Some(result["returned"].get(0).cloned().unwrap_or(Value::Null))
    }
}

/// One `evi dev` session that opens a temporary project in Rustudio.
/// Dropping it stops evi and the Rustudio it launched.
pub struct DevSession {
    pub root: PathBuf,
    pub evi: Child,
    pub mcp: Mcp,
}

impl DevSession {
    /// `write` puts the project's files into a folder. evi.toml gets `studio` under
    /// `[studio]` and `rest` at its end.
    pub fn start(rustudio: &Path, studio: &str, rest: &str, write: impl FnOnce(&Path)) -> Self {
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
        fs::create_dir_all(&project).expect("project dir");
        fs::create_dir_all(root.join("sessions")).expect("sessions dir");
        fs::create_dir_all(root.join("state")).expect("state dir");

        let plugin = root.join("EviPlugin.rbxm");
        build_plugin(&plugin);

        fs::create_dir_all(root.join("content")).expect("content dir");
        write(&project);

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
                 [studio]\n{studio}bin = {:?}\nargs = [{rustudio_args}]\n\n\
                 [bridge]\nlisten_port = {}\n\n{rest}",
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

    pub fn project(&self) -> PathBuf {
        self.root.join("project")
    }

    /// Whether a line of Rustudio's Output contains `needle`.
    pub fn output_contains(&self, needle: &str) -> bool {
        self.mcp
            .call("read_output", json!({}))
            .and_then(|output| output["lines"].as_array().cloned())
            .is_some_and(|lines| {
                lines
                    .iter()
                    .any(|line| line["text"].as_str().is_some_and(|t| t.contains(needle)))
            })
    }

    pub fn plugin_loaded(&self) -> bool {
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
