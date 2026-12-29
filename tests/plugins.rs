//! The datastore plugin in examples/plugins, from the outside: over HTTP, and in a
//! playtest in Rustudio.

mod common;
#[path = "common/studio.rs"]
mod studio;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Stdio};
use std::time::Duration;

use common::Project;
use serde_json::{Value, json};
use studio::{DevSession, SYNC_TIMEOUT, free_port, rustudio_or_skip, wait_until};

const FOLDER: &str =
    "[plugins.datastore]\npath = \"plugins/datastore\"\noptions.folder = \"data\"\n";

fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).expect("folder");
    for entry in fs::read_dir(from).expect("example").flatten() {
        let target = to.join(entry.file_name());
        match entry.path().is_dir() {
            true => copy(&entry.path(), &target),
            false => fs::copy(entry.path(), target).map(drop).expect("copy"),
        }
    }
}

/// The parts of the example that Git has.
fn copy_example(to: &Path) {
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/plugins");
    for folder in ["src", "plugins"] {
        copy(&example.join(folder), &to.join(folder));
    }
    let project = "default.project.json";
    fs::copy(example.join(project), to.join(project)).expect("copy");
}

/// `evi dev` without a Studio.
struct Dev<'a> {
    project: &'a Project,
    port: u16,
    evi: Child,
}

impl<'a> Dev<'a> {
    fn start(project: &'a Project) -> Self {
        let port = free_port();
        let log = fs::File::create(project.path("log.txt")).expect("log");
        let evi = project
            .command(&["dev", "--port", &port.to_string()])
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("log"))
            .stderr(log)
            .spawn()
            .expect("evi runs");
        let dev = Self { project, port, evi };
        wait_until(SYNC_TIMEOUT, || {
            TcpStream::connect(("127.0.0.1", port)).ok()
        })
        .unwrap_or_else(|| panic!("evi dev never listened: {}", project.read("log.txt")));
        dev
    }

    /// Status and body of the response.
    fn send(&self, method: &str, path: &str, headers: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("timeout");
        let (port, length) = (self.port, body.len());
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: localhost:{port}\r\n{headers}\
             Content-Length: {length}\r\nConnection: close\r\n\r\n{body}"
        )
        .expect("request");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("response");
        // Rojo's own answers aren't text.
        let raw = String::from_utf8_lossy(&raw);
        let (head, body) = raw.split_once("\r\n\r\n").expect("response head");
        let status = head.split(' ').nth(1).and_then(|code| code.parse().ok());
        (status.expect("status"), body.to_string())
    }

    fn get(&self, path: &str) -> (u16, String) {
        self.send("GET", path, "", "")
    }

    /// Wait for something that changes with the plugin's files.
    fn wait_for(&self, path: &str, status: u16) -> String {
        wait_until(SYNC_TIMEOUT, || {
            let (current, body) = self.get(path);
            (current == status).then_some(body)
        })
        .unwrap_or_else(|| {
            panic!(
                "{path} never answered with {status}: {}",
                self.project.read("log.txt")
            )
        })
    }
}

impl Drop for Dev<'_> {
    fn drop(&mut self) {
        let _ = self.evi.kill();
        let _ = self.evi.wait();
    }
}

fn example() -> Project {
    let project = Project::empty();
    copy_example(&project.path(""));
    project.write("evi.toml", FOLDER);
    project
}

#[test]
fn the_datastore_keeps_values_in_files() {
    let project = example();
    let dev = Dev::start(&project);
    assert_eq!(dev.get("/datastore/Coins/player"), (404, String::new()));
    let put = dev.send("PUT", "/datastore/Coins/player", "", "{\"coins\":5}");
    assert_eq!(put, (204, String::new()));
    assert_eq!(project.read("data/Coins/player.json"), "{\"coins\":5}");

    // A key can't lead out of the folder.
    let path = "/datastore/%2E%2E/%2E%2E%2F%2E%2E%2Fescaped";
    assert_eq!(dev.send("PUT", path, "", "1").0, 204);
    assert_eq!(dev.get(path), (200, "1".to_string()));
    assert_eq!(
        project.read("data/%2E%2E/%2E%2E%2F%2E%2E%2Fescaped.json"),
        "1"
    );

    assert_eq!(dev.send("POST", "/datastore/Coins/player", "", "").0, 405);
    assert_eq!(dev.get("/something/else").0, 404);
    // Rojo still has its own.
    assert_eq!(dev.get("/api/nope").0, 404);

    // Values outlive evi.
    drop(dev);
    let dev = Dev::start(&project);
    let value = "{\"coins\":5}".to_string();
    assert_eq!(dev.get("/datastore/Coins/player"), (200, value));
    assert_eq!(dev.send("DELETE", "/datastore/Coins/player", "", "").0, 204);
    assert_eq!(dev.get("/datastore/Coins/player").0, 404);
}

#[test]
fn other_websites_cant_reach_plugins() {
    let project = example();
    let dev = Dev::start(&project);
    assert_eq!(dev.send("PUT", "/datastore/Coins/player", "", "5").0, 204);
    for header in [
        // What browsers add for a page of another site, and of another port.
        "Sec-Fetch-Site: cross-site\r\n",
        "Sec-Fetch-Site: same-site\r\n",
        "Origin: https://example.com\r\n",
        "Origin: http://localhost:3000\r\n",
    ] {
        for method in ["GET", "DELETE"] {
            let (status, _) = dev.send(method, "/datastore/Coins/player", header, "");
            assert_eq!(status, 404, "{method} with {header}");
        }
    }
    let allowed = "Sec-Fetch-Site: same-origin\r\n";
    let answer = dev.send("GET", "/datastore/Coins/player", allowed, "");
    assert_eq!(answer, (200, "5".to_string()));
}

#[test]
fn a_changed_plugin_starts_again() {
    let project = Project::empty();
    project.write(
        "default.project.json",
        r#"{ "name": "game", "tree": { "$className": "DataModel" } }"#,
    );
    project.write("evi.toml", "[plugins]\ntest = \"tools/test\"\n");
    let server = |body: &str| {
        let source = format!("return function(server)\n{body}\nend\n");
        project.write("tools/test/server.luau", source);
    };
    project.write("tools/test/text.luau", "return \"from a neighbor\"\n");
    server(
        "local text = require(\"./text\")
        server.get(\"/one\", function(request) return text .. request.query.n end)",
    );
    let dev = Dev::start(&project);
    let one = dev.get("/one?n=1%202");
    assert_eq!(one, (200, "from a neighbor1 2".to_string()));

    // Mistakes are answered and logged, and only cost the request.
    server(
        "server.get(\"/two\", function() error(\"broken\") end)
        server.post(\"/two\", function(request) return { status = 201, body = request.body } end)
        server.get(\"/list\", function() return { 1, 2 } end)",
    );
    let error = dev.wait_for("/two", 500);
    assert!(error.contains("tools/test/server:2: broken"), "{error}");
    assert!(project.read("log.txt").contains("broken"));
    assert_eq!(dev.get("/one").0, 404);
    let posted = dev.send("POST", "/two", "", "text");
    assert_eq!(posted, (201, "text".to_string()));
    let (status, error) = dev.get("/list");
    assert!(status == 500 && error.contains("serde.encode"), "{error}");

    // Neither an endless loop nor a syntax error is the end of it.
    server("while true do end");
    dev.wait_for("/two", 404);
    server("return +");
    let log = || project.read("log.txt");
    wait_until(SYNC_TIMEOUT, || {
        log().contains("syntax error").then_some(())
    })
    .unwrap_or_else(|| panic!("{}", log()));
    server("server.get(\"/three\", function() return \"fine\" end)");
    assert_eq!(dev.wait_for("/three", 200), "fine");
}

#[test]
fn a_folder_without_a_plugin_is_an_error() {
    let project = example();
    project.write("evi.toml", "[plugins]\nnothing = \"src\"\n");
    let output = project.run(&["dev"]);
    let text = common::text(&output);
    assert!(!output.status.success());
    assert!(
        text.contains("plugin nothing needs a server.luau or a studio.luau in src"),
        "{text}"
    );
}

/// Only the module that says that there is no server, and nothing of the plugin.
#[test]
fn places_for_players_have_no_plugins() {
    let project = example();
    project.succeed(&["build", "-o", "game.rbxlx"]);
    let place = project.read("game.rbxlx");
    assert!(
        place.contains("<string name=\"Name\">evi</string>"),
        "{place}"
    );
    assert!(!place.contains("Attributes") && !place.contains("CreateToolbar"));

    project.write("evi.toml", "");
    project.succeed(&["build", "-o", "game.rbxlx"]);
    let place = project.read("game.rbxlx");
    assert!(!place.contains("<string name=\"Name\">evi</string>"));
}

#[test]
fn the_example_passes_the_checks() {
    let project = example();
    let settings = "[project]\nsrc_dirs = [\"src\", \"plugins\"]\n\n[analyze]\nsolver = ";
    for solver in ["new", "old"] {
        project.write("evi.toml", format!("{settings}\"{solver}\"\n\n{FOLDER}"));
        project.succeed(&["check"]);
    }
}

#[test]
fn a_playtest_saves_to_files() {
    let Some(rustudio) = rustudio_or_skip("a_playtest_saves_to_files") else {
        return;
    };
    let mut session = DevSession::start(&rustudio, "auto_open = true\n", FOLDER, copy_example);
    let url = |session: &DevSession| {
        session
            .mcp
            .eval("return game.ReplicatedStorage.evi:GetAttribute(\"Url\")")
    };
    wait_until(SYNC_TIMEOUT, || url(&session)?.as_str().map(drop))
        .expect("the place never got the server's URL");
    let ran = "Running evi plugin 'datastore'";
    wait_until(SYNC_TIMEOUT, || session.output_contains(ran).then_some(()))
        .expect("the Studio side never ran");

    let saved = session.project().join("data/Visits/total.json");
    for visits in ["1", "2"] {
        // Without a client, whose character would wait for downloads.
        session.mcp.call("play", json!({ "mode": "run" }));
        wait_until(SYNC_TIMEOUT, || {
            (fs::read_to_string(&saved).ok()? == visits).then_some(())
        })
        .unwrap_or_else(|| panic!("visit {visits} was never saved"));
        session.mcp.call("stop", json!({}));
    }

    // The Studio side starts again when it changes, after cleaning up.
    let studio = session.project().join("plugins/datastore/studio.luau");
    let version = |name: &str| {
        let source = format!(
            "return function(studio)
                print(\"start {name}\", studio.options.folder, studio.plugin ~= nil)
                return function() print(\"stop {name}\") end
            end"
        );
        fs::write(&studio, source).expect("studio.luau");
    };
    version("a");
    wait_until(SYNC_TIMEOUT, || {
        session.output_contains("start a data true").then_some(())
    })
    .expect("the changed Studio side never ran");
    version("b");
    wait_until(SYNC_TIMEOUT, || {
        let restarted = session.output_contains("start b") && session.output_contains("stop a");
        restarted.then_some(())
    })
    .expect("the Studio side never cleaned up");

    // Without evi, the game goes back to the real thing.
    session.evi.kill().expect("stop evi");
    wait_until(SYNC_TIMEOUT, || {
        (url(&session)? == Value::Null).then_some(())
    })
    .expect("the place kept the URL of a server that is gone");
    assert!(session.output_contains("stop b"));
}
