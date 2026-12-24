//! `evi lsp` keeps up with changes, so that nobody has to reload it.
#![cfg(unix)]

mod common;

use std::env;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use common::*;
use serde_json::{Value, json};

const FILE: &str = "src/shared/Main.luau";
const CREATED: u8 = 1;
const CHANGED: u8 = 2;
const DELETED: u8 = 3;
const TIMEOUT: Duration = Duration::from_secs(60);

/// Behaves like VS Code with the Luau LSP extension.
struct Editor<'a> {
    project: &'a Project,
    child: Child,
    input: Option<ChildStdin>,
    output: mpsc::Receiver<Value>,
    next_id: u64,
    watched: Vec<Value>,
    /// How often it was told to ask for diagnostics again.
    refreshes: usize,
    /// Answers that nobody waited for yet.
    answers: Vec<Value>,
}

impl<'a> Editor<'a> {
    fn start(project: &'a Project) -> Self {
        Self::start_with(
            project,
            json!({
                "workspace": {
                    "configuration": true,
                    "diagnostics": { "refreshSupport": true },
                    "didChangeWatchedFiles": {
                        "dynamicRegistration": true, "relativePatternSupport": true
                    }
                },
                "textDocument": { "diagnostic": {} }
            }),
        )
    }

    fn start_with(project: &'a Project, capabilities: Value) -> Self {
        let mut child = project
            .command(&["lsp"])
            .env("TMPDIR", temp_dir(project))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("evi lsp");
        let input = child.stdin.take();
        let mut reader = BufReader::new(child.stdout.take().expect("stdout"));
        let (messages, output) = mpsc::channel();
        thread::spawn(move || {
            while let Some(message) = read_message(&mut reader) {
                if messages.send(message).is_err() {
                    break;
                }
            }
        });
        let mut editor = Self {
            project,
            child,
            input,
            output,
            next_id: 1,
            watched: Vec::new(),
            refreshes: 0,
            answers: Vec::new(),
        };
        let root = uri(&project.path(""));
        let id = editor.request(
            "initialize",
            json!({
                "processId": null, "rootUri": root, "capabilities": capabilities,
                "workspaceFolders": [{ "uri": root, "name": "game" }]
            }),
        );
        editor.answer(id);
        editor.notify("initialized", json!({}));
        editor
    }

    fn send(&mut self, message: Value) {
        let body = message.to_string();
        let input = self.input.as_mut().expect("stdin");
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("send");
        input.flush().expect("send");
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn request(&mut self, method: &str, params: Value) -> u64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// Handle one message from the server.
    fn receive(&mut self) {
        let message = self.output.recv_timeout(TIMEOUT).expect("a message");
        let Some(method) = message["method"].as_str() else {
            self.answers.push(message);
            return;
        };
        let mut result = Value::Null;
        match method {
            "client/registerCapability" => {
                for registration in message["params"]["registrations"].as_array().unwrap() {
                    let watchers = registration["registerOptions"]["watchers"].as_array();
                    self.watched.extend(watchers.into_iter().flatten().cloned());
                }
            }
            "workspace/diagnostic/refresh" => self.refreshes += 1,
            "workspace/configuration" => {
                let items = message["params"]["items"].as_array().unwrap();
                result = Value::Array(vec![json!({}); items.len()]);
            }
            _ => {}
        }
        if let Some(id) = message.get("id") {
            self.send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
        }
    }

    fn answer(&mut self, id: u64) -> Value {
        loop {
            if let Some(index) = self.answers.iter().position(|answer| answer["id"] == id) {
                return self.answers.remove(index);
            }
            self.receive();
        }
    }

    fn open(&mut self, file: &str) {
        let text = self.project.read(file);
        let uri = uri(&self.project.path(file));
        self.notify(
            "textDocument/didOpen",
            json!({ "textDocument": {
                "uri": uri, "languageId": "luau", "version": 1, "text": text
            } }),
        );
    }

    fn problems(&mut self, file: &str) -> String {
        loop {
            let id = self.request(
                "textDocument/diagnostic",
                json!({ "textDocument": { "uri": uri(&self.project.path(file)) } }),
            );
            let answer = self.answer(id);
            if answer["error"]["data"]["retriggerRequest"] == true {
                continue;
            }
            let items = answer["result"]["items"].as_array();
            return items
                .unwrap_or_else(|| panic!("{answer}"))
                .iter()
                .map(|item| format!("{}\n", item["message"].as_str().unwrap()))
                .collect();
        }
    }

    /// The names that are suggested at a place in the file.
    fn completions(&mut self, file: &str, line: usize, character: usize) -> Vec<String> {
        let id = self.request(
            "textDocument/completion",
            json!({
                "textDocument": { "uri": uri(&self.project.path(file)) },
                "position": { "line": line, "character": character }
            }),
        );
        let answer = self.answer(id);
        let items = answer["result"].as_array().expect("suggestions").iter();
        items
            .map(|item| item["label"].as_str().expect("label").to_string())
            .collect()
    }

    /// Report changes on disk. Only asks for the problems again when told to, until
    /// they are as expected.
    fn after(&mut self, changes: &[(&str, u8)], file: &str, expected: impl Fn(&str) -> bool) {
        let mut seen = self.refreshes;
        let changes: Vec<_> = changes
            .iter()
            .map(|(path, kind)| json!({ "uri": uri(&self.project.path(path)), "type": kind }))
            .collect();
        self.notify(
            "workspace/didChangeWatchedFiles",
            json!({ "changes": changes }),
        );
        loop {
            while self.refreshes == seen {
                self.receive();
            }
            seen = self.refreshes;
            if expected(&self.problems(file)) {
                return;
            }
        }
    }

    fn exit(mut self) {
        let id = self.request("shutdown", Value::Null);
        self.answer(id);
        self.notify("exit", Value::Null);
        assert!(self.child.wait().expect("exit").success());
    }
}

impl Drop for Editor<'_> {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_message(reader: &mut impl BufRead) -> Option<Value> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            return None;
        }
        match line.trim().split_once(": ") {
            Some((_, value)) => length = value.parse().unwrap_or(length),
            None => break,
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn uri(path: &Path) -> String {
    let root = env::temp_dir();
    let real = root.canonicalize().expect("temp dir");
    let path = path.strip_prefix(&root).expect("path in temp dir");
    let path = real.join(path).components().collect::<std::path::PathBuf>();
    format!("file://{}", path.display())
}

/// A temporary directory for the server alone, to see what it leaves behind.
fn temp_dir(project: &Project) -> std::path::PathBuf {
    let dir = project.root.join("tmp");
    fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn project(main: &str) -> Project {
    let project = Project::new();
    project.write(FILE, main);
    project
}

#[test]
fn a_change_outside_the_editor_updates_open_files() {
    let project =
        project("local other = require(\"./Other\")\nlocal n: number = other\nreturn n\n");
    project.write("src/shared/Other.luau", "return \"text\"\n");
    let mut editor = Editor::start(&project);
    editor.open(FILE);
    assert!(editor.problems(FILE).contains("number"));

    // VS Code keeps this request open, and luau-lsp then doesn't ask for a refresh.
    editor.request(
        "workspace/diagnostic",
        json!({ "previousResultIds": [], "partialResultToken": "all" }),
    );
    project.write("src/shared/Other.luau", "return 1\n");
    editor.after(&[("src/shared/Other.luau", CHANGED)], FILE, str::is_empty);
}

#[test]
fn new_folders_and_packages_get_their_alias() {
    let project = project(
        "local extra = require(\"@extra/Thing\")\nlocal Package = require(\"@Package\")\n\
         return { extra, Package }\n",
    );
    let mut editor = Editor::start(&project);
    editor.open(FILE);
    assert_eq!(editor.problems(FILE).matches("Unknown require").count(), 2);

    project.write("src/extra/Thing.luau", "return 1\n");
    editor.after(&[("src/extra/Thing.luau", CREATED)], FILE, |problems| {
        problems.matches("Unknown require").count() == 1
    });
    project.write("Packages/Package.lua", "return 1\n");
    editor.after(&[("Packages/Package.lua", CREATED)], FILE, str::is_empty);
}

#[test]
fn jest_has_an_alias() {
    let project = project("local count: number = require(\"@JestGlobals\").it\nreturn count\n");
    project.write(
        "src/shared/Matchers.luau",
        "local JestGlobals = require(\"@JestGlobals\")\nJestGlobals.",
    );
    project.write("src/shared/Alias.luau", "require(\"@\")");
    let mut editor = Editor::start(&project);

    editor.open(FILE);
    let problems = editor.problems(FILE);
    assert!(!problems.contains("Unknown require"), "{problems}");
    assert!(problems.contains("number"), "{problems}");

    editor.open("src/shared/Matchers.luau");
    let functions = editor.completions("src/shared/Matchers.luau", 1, 12);
    for name in ["describe", "expect", "it", "jest"] {
        assert!(functions.contains(&name.to_string()), "{functions:?}");
    }

    editor.open("src/shared/Alias.luau");
    let aliases = editor.completions("src/shared/Alias.luau", 0, 10);
    assert!(aliases.contains(&"@JestGlobals".to_string()), "{aliases:?}");
}

#[test]
fn a_restart_goes_unnoticed() {
    let project = project("return 1\n");
    let mut editor = Editor::start(&project);
    editor.open(FILE);
    assert_eq!(editor.problems(FILE), "");
    let document = uri(&project.path(FILE));
    // Not saved, so only the editor has it.
    editor.notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": document, "version": 2 },
            "contentChanges": [{ "text": "local n: number = \"unsaved\"\nreturn n\n" }]
        }),
    );
    let held = editor.request(
        "workspace/diagnostic",
        json!({ "previousResultIds": [], "partialResultToken": "all" }),
    );
    let watched = editor.watched.len();

    // Something that luau-lsp only reads when it starts.
    let config = project.read("evi.toml");
    let nocheck = format!("{config}\n[analyze]\nlanguage_mode = \"nocheck\"\n");
    project.write("evi.toml", &nocheck);
    editor.after(&[("evi.toml", CHANGED)], FILE, str::is_empty);
    let answer = editor.answer(held);
    assert_eq!(answer["error"]["data"]["retriggerRequest"], true);

    // A mistake in it doesn't take the settings away.
    project.write("evi.toml", "[analyze\n");
    editor.after(&[("evi.toml", CHANGED)], FILE, str::is_empty);

    project.write("evi.toml", &config);
    editor.after(&[("evi.toml", CHANGED)], FILE, |problems| {
        problems.contains("number")
    });
    // Later edits still arrive.
    editor.notify(
        "textDocument/didChange",
        json!({
            "textDocument": { "uri": document, "version": 3 },
            "contentChanges": [{
                "range": {
                    "start": { "line": 0, "character": 18 },
                    "end": { "line": 0, "character": 27 }
                },
                "text": "1"
            }]
        }),
    );
    assert_eq!(editor.problems(FILE), "");
    assert_eq!(editor.watched.len(), watched, "nothing is watched twice");
    editor.exit();
}

#[test]
fn the_sourcemap_is_temporary_and_up_to_date() {
    let project =
        project("local late = require(script.Parent.Late)\nlocal n: number = late\nreturn n\n");
    // From before Late was there, but newer than the project file.
    project.write(
        "sourcemap.json",
        r#"{"name":"game","className":"DataModel"}"#,
    );
    let stale = project.read("sourcemap.json");
    project.write("src/shared/Late.luau", "return 1\n");
    let mut editor = Editor::start(&project);
    editor.open(FILE);
    assert_eq!(editor.problems(FILE), "");

    fs::remove_file(project.path("src/shared/Late.luau")).unwrap();
    editor.after(&[("src/shared/Late.luau", DELETED)], FILE, |problems| {
        problems.contains("Late")
    });
    assert_eq!(project.read("sourcemap.json"), stale);

    let runs = || {
        fs::read_dir(temp_dir(&project))
            .unwrap()
            .flatten()
            .filter(|entry| entry.file_name().to_string_lossy().starts_with("evi-run-"))
            .count()
    };
    assert_eq!(runs(), 1);
    editor.exit();
    assert_eq!(runs(), 0);
}

#[test]
fn the_game_can_change_shape() {
    let project = project(
        "local ReplicatedStorage = game:GetService(\"ReplicatedStorage\")\n\
         return require(ReplicatedStorage.Lib.Thing)\n",
    );
    project.write("lib/Thing.luau", "return 1\n");
    let mut editor = Editor::start(&project);
    editor.open(FILE);
    assert!(editor.problems(FILE).contains("Lib"));
    let watches = |editor: &Editor, what: &str| {
        editor
            .watched
            .iter()
            .any(|watcher| watcher.to_string().contains(what))
    };
    assert!(watches(&editor, "**/evi.toml"));
    assert!(watches(&editor, "**/*.project.{json,jsonc}"));
    assert!(watches(&editor, "/game/src"));
    assert!(!watches(&editor, "/game/lib"));

    let mut tree: Value = serde_json::from_str(&project.read("default.project.json")).unwrap();
    tree["tree"]["ReplicatedStorage"]["Lib"] = json!({ "$path": "lib" });
    project.write("default.project.json", tree.to_string());
    editor.after(&[("default.project.json", CHANGED)], FILE, str::is_empty);
    assert!(watches(&editor, "/game/lib"));

    // Editors may leave out the files in it.
    fs::remove_dir_all(project.path("lib")).unwrap();
    project.write("lib/Other.luau", "return 1\n");
    editor.after(&[("lib", DELETED)], FILE, |problems| {
        problems.contains("Thing")
    });
}

#[test]
fn an_editor_without_configuration_gets_the_sourcemap() {
    let project = project("return require(script.Parent.Missing)\n");
    let capabilities = json!({ "textDocument": { "diagnostic": {} } });
    let mut editor = Editor::start_with(&project, capabilities.clone());
    editor.open(FILE);
    assert!(editor.problems(FILE).contains("Missing"));
    drop(editor);

    project.write("src/shared/Missing.luau", "return 1\n");
    let mut editor = Editor::start_with(&project, capabilities);
    editor.open(FILE);
    assert_eq!(editor.problems(FILE), "");
}
