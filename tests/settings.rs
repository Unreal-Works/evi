//! Settings for formatting, linting and types in evi.toml, and what happens to the
//! files that they replace.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::Stdio;

use common::*;

const FILE: &str = "src/shared/File.luau";

fn configure(project: &Project, settings: &str) {
    let config = project.read("evi.toml");
    project.write("evi.toml", format!("{config}\n{settings}\n"));
}

#[track_caller]
fn passes(project: &Project, args: &[&str]) -> String {
    let output = project.run(args);
    assert!(output.status.success(), "evi {args:?}: {}", text(&output));
    text(&output)
}

#[track_caller]
fn fails(project: &Project, args: &[&str], expected: &str) {
    let output = project.run(args);
    let shown = text(&output);
    assert!(
        !output.status.success() && shown.contains(expected),
        "evi {args:?}: {shown}"
    );
}

#[test]
fn a_new_project_needs_only_evi_toml() {
    let project = Project::new();
    for file in ["stylua.toml", "selene.toml", ".luaurc"] {
        assert!(!project.path(file).exists(), "{file}");
    }
    passes(&project, &["check"]);
}

#[test]
fn formats_with_the_settings() {
    let project = Project::new();
    let tabs = "do\n\tprint(\"hi\")\nend\n";
    project.write(FILE, tabs);
    passes(&project, &["fmt", "--check"]);

    configure(&project, "[fmt]\nindent_type = \"Spaces\"");
    fails(&project, &["fmt", "--check"], "unformatted");
    passes(&project, &["fmt"]);
    assert_eq!(project.read(FILE), "do\n    print(\"hi\")\nend\n");

    // The file that StyLua itself reads still works, and says that it does.
    project.write("stylua.toml", "quote_style = \"ForceSingle\"\n");
    let shown = passes(&project, &["fmt"]);
    assert!(shown.contains("stylua.toml is used instead"), "{shown}");
    assert_eq!(project.read(FILE), "do\n\tprint('hi')\nend\n");
}

#[test]
fn formats_again_only_after_a_change() {
    let project = Project::new();
    project.write(FILE, "local   a = 1\nreturn a\n");
    fails(&project, &["fmt", "--check"], "unformatted");
    fails(&project, &["fmt", "--check"], "unformatted");
    passes(&project, &["fmt"]);
    passes(&project, &["fmt", "--check"]);
    passes(&project, &["fmt", "--check"]);

    project.write(FILE, "local   b = 1\nreturn b\n");
    fails(&project, &["fmt", "--check"], "unformatted");
    project.write(FILE, "local a = 1\nreturn a\n");
    passes(&project, &["fmt", "--check"]);
}

#[test]
fn lints_with_the_settings() {
    let project = Project::new();
    project.write(FILE, "local a = 1\nlocal a = 2\nreturn a + mine\n");
    fails(&project, &["lint"], "undefined_variable");

    configure(
        &project,
        "[lint]\nstd = \"roblox+mine\"\nrules = { shadowing = \"allow\", unused_variable = \"allow\" }",
    );
    project.write("mine.yml", "globals:\n  mine:\n    any: true\n");
    let shown = passes(&project, &["lint"]);
    assert!(!shown.contains("shadowing"), "{shown}");

    project.write("selene.toml", "std = \"roblox\"\n");
    fails(&project, &["lint"], "selene.toml is used instead");
}

#[test]
fn checks_types_with_the_settings() {
    let project = Project::new();
    project.write("src/shared/lib/One.luau", "return 1\n");
    project.write(
        FILE,
        "local function f(x)\n\treturn x.y.z\nend\nreturn f(1)\n",
    );
    fails(&project, &["analyze"], "TypeError");
    configure(&project, "[analyze]\nlanguage_mode = \"nocheck\"");
    passes(&project, &["analyze"]);

    // A .luaurc goes on top.
    project.write(".luaurc", "{ \"languageMode\": \"strict\" }\n");
    fails(&project, &["analyze"], "TypeError");
    fs::remove_file(project.path(".luaurc")).expect("remove .luaurc");

    project.write(
        FILE,
        "--!strict\nlocal one: string = require(\"@lib/One\")\nreturn one\n",
    );
    fails(&project, &["analyze"], "Unknown require");
    configure(&project, "aliases = { lib = \"./src/shared/lib\" }");
    fails(&project, &["analyze"], "'number'");
    project.write(
        FILE,
        "--!strict\nlocal one: number = require(\"@lib/One\")\nreturn one\n",
    );
    passes(&project, &["analyze"]);
}

#[test]
fn a_typo_is_an_error() {
    for section in ["fmt", "lint", "analyze"] {
        let project = Project::new();
        configure(&project, &format!("[{section}]\ncolum_width = 100"));
        fails(&project, &["check"], "colum_width");
    }
}

#[test]
fn line_endings_stay_unless_they_are_set() {
    let project = Project::new();
    project.write(FILE, "local a = 1\r\n\r\nreturn a\r\n");
    passes(&project, &["fmt", "--check"]);
    project.write(FILE, "local   a = 1\r\n\r\nreturn a\r\n");
    fails(&project, &["fmt", "--check"], "expected `local a = 1`");
    passes(&project, &["fmt"]);
    assert_eq!(project.read(FILE), "local a = 1\r\n\r\nreturn a\r\n");

    configure(&project, "[fmt]\nline_endings = \"Unix\"");
    fails(&project, &["fmt", "--check"], "not formatted");
    passes(&project, &["fmt"]);
    assert_eq!(project.read(FILE), "local a = 1\n\nreturn a\n");
}

#[test]
fn the_generated_module_has_the_same_format() {
    let project = Project::new();
    configure(&project, "[fmt]\nindent_type = \"Spaces\"");
    project.write("assets/ui/coin.png", PNG);
    passes(&project, &["build", "--local"]);
    let module = project.read(MODULE);
    assert!(module.contains("\n        ui = {"), "{module}");
}

/// Opens `file` in `evi lsp` run from the project's folder. Returns the edits of
/// formatting it, and every message about it until then.
fn open_in_editor(project: &Project, file: &str) -> (serde_json::Value, String) {
    let root = uri(&project.path(""));
    let document = uri(&project.path(file));
    let mut child = project
        .command(&["lsp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("evi lsp");
    let mut input = child.stdin.take().expect("stdin");
    let mut output = BufReader::new(child.stdout.take().expect("stdout"));

    let mut send = |message: serde_json::Value| {
        let body = message.to_string();
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).expect("send");
        input.flush().expect("send");
    };
    let mut answer = |id: u64| {
        let mut seen = String::new();
        loop {
            let mut length = 0;
            loop {
                let mut line = String::new();
                assert!(output.read_line(&mut line).expect("read") > 0, "{seen}");
                match line.trim().split_once(": ") {
                    Some((_, value)) => length = value.parse().unwrap_or(length),
                    None => break,
                }
            }
            let mut body = vec![0; length];
            output.read_exact(&mut body).expect("read");
            let message: serde_json::Value = serde_json::from_slice(&body).expect("json");
            if message["id"] == id && message.get("method").is_none() {
                return (message["result"].clone(), seen);
            }
            seen.push_str(&message.to_string());
            seen.push('\n');
        }
    };

    send(serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "processId": null, "rootUri": root, "capabilities": {
                "textDocument": { "diagnostic": {} }
            },
            "workspaceFolders": [{ "uri": root, "name": "game" }]
        }
    }));
    answer(1);
    send(serde_json::json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }));
    send(serde_json::json!({
        "jsonrpc": "2.0", "method": "textDocument/didOpen",
        "params": { "textDocument": {
            "uri": document, "languageId": "luau", "version": 1, "text": project.read(file)
        } }
    }));
    send(serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "textDocument/diagnostic",
        "params": { "textDocument": { "uri": document } }
    }));
    let (types, lints) = answer(2);
    send(serde_json::json!({
        "jsonrpc": "2.0", "id": 3, "method": "textDocument/formatting",
        "params": {
            "textDocument": { "uri": document },
            "options": { "tabSize": 4, "insertSpaces": true }
        }
    }));
    let (edits, _) = answer(3);
    let _ = child.kill();
    let _ = child.wait();
    (edits, format!("{lints}{types}"))
}

#[test]
fn the_editor_agrees() {
    let project = Project::new();
    project.write(
        FILE,
        "local function f(x)\n\treturn x.y.z\nend\nlocal a = f(1)\nlocal a = a\nreturn a\n",
    );
    let (edits, problems) = open_in_editor(&project, FILE);
    assert_eq!(edits, serde_json::json!([]), "formatted with tabs");
    assert!(problems.contains("TypeError"), "{problems}");
    assert!(problems.contains("shadowing"), "{problems}");

    configure(&project, "[fmt]\nindent_type = \"Spaces\"");
    configure(&project, "[lint]\nrules = { shadowing = \"allow\" }");
    configure(&project, "[analyze]\nlanguage_mode = \"nocheck\"");
    let (edits, problems) = open_in_editor(&project, FILE);
    assert_eq!(edits[0]["newText"], "    ", "{edits}");
    assert!(!problems.contains("TypeError"), "{problems}");
    assert!(!problems.contains("shadowing"), "{problems}");
}
