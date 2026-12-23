//! Require-by-string aliases from `[aliases]` and installed Wally packages,
//! across `evi analyze`, `evi build`, and `evi lsp`.

mod common;

use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::Stdio;

use common::*;
use rbx_dom_weak::types::{Ref, Variant};
use rbx_dom_weak::{WeakDom, ustr};

fn setup_project() -> Project {
    let project = Project::new();
    project.write(
        "default.project.json",
        r#"{
  "name": "game",
  "tree": {
    "$className": "DataModel",
    "ReplicatedStorage": {
      "Shared": { "$path": "src/shared" },
      "Packages": { "$path": "Packages" }
    },
    "ServerScriptService": {
      "Server": { "$path": "src/server" }
    },
    "StarterPlayer": {
      "StarterPlayerScripts": {
        "Client": { "$path": "src/client" }
      }
    },
    "Workspace": {
      "$path": "src/workspace"
    }
  }
}
"#,
    );
    project.write(
        "Packages/_Index/centau_vide@0.4.0/vide/init.luau",
        "--!strict\nexport type Source<T> = () -> T\nlocal function source<T>(value: T): Source<T>\n\treturn function()\n\t\treturn value\n\tend\nend\nreturn { source = source }\n",
    );
    project.write(
        "Packages/Vide.lua",
        "local Package = require(script.Parent._Index[\"centau_vide@0.4.0\"][\"vide\"])\nexport type Source<T> = Package.Source<T>\nreturn Package\n",
    );
    project.write(
        "src/client/stores/appStore.luau",
        "--!strict\nexport type State = { count: number }\nlocal function getCount(): number\n\treturn 42\nend\nreturn { getCount = getCount }\n",
    );
    project.write(
        "src/shared/Utils.luau",
        "--!strict\nlocal function double(n: number): number\n\treturn n * 2\nend\nreturn { double = double }\n",
    );
    // Zero [aliases] configuration needed: src/* folders and Packages/* work out of the box.
    project
}

fn child_named(dom: &WeakDom, parent: Ref, name: &str) -> Option<Ref> {
    dom.get_by_ref(parent)?
        .children()
        .iter()
        .copied()
        .find(|&id| dom.get_by_ref(id).is_some_and(|inst| inst.name == name))
}

fn script_source(dom: &WeakDom, id: Ref) -> Option<&str> {
    match dom.get_by_ref(id)?.properties.get(&ustr("Source")) {
        Some(Variant::String(source)) => Some(source.as_str()),
        _ => None,
    }
}

#[test]
fn analyze_resolves_project_and_package_aliases() {
    let project = setup_project();
    project.write(
        "src/client/App.luau",
        "--!strict\n\
         local Vide = require(\"@Vide\")\n\
         local appStore = require(\"@client/stores/appStore\")\n\
         local Utils = require(\"@shared/Utils\")\n\
         local count: Vide.Source<number> = Vide.source(Utils.double(appStore.getCount()))\n\
         return count\n",
    );
    project.succeed(&["analyze"]);

    // Verify types are genuinely checked rather than falling back to any.
    project.write(
        "src/client/App.luau",
        "--!strict\n\
         local Vide = require(\"@Vide\")\n\
         local appStore = require(\"@client/stores/appStore\")\n\
         local bad: Vide.Source<string> = Vide.source(appStore.getCount())\n\
         return bad\n",
    );
    let output = project.run(&["analyze"]);
    assert!(!output.status.success(), "{}", text(&output));
    assert!(text(&output).contains("TypeError"), "{}", text(&output));

    // User aliases in [aliases] override installed packages of the same name.
    project.write(
        "src/shared/VideWrapper.luau",
        "--!strict\nreturn { label = \"wrapped\" }\n",
    );
    let config = project.read("evi.toml");
    project.write(
        "evi.toml",
        format!("{config}\n[aliases]\nVide = \"src/shared/VideWrapper\"\n"),
    );
    project.write(
        "src/client/App.luau",
        "--!strict\nlocal Vide = require(\"@Vide\")\nlocal label: string = Vide.label\nreturn label\n",
    );
    project.succeed(&["analyze"]);
}

#[test]
fn build_injects_config_modules_into_place() {
    let project = setup_project();
    project.succeed(&["build"]);

    let place_file = File::open(project.path("build/game.rbxl")).expect("built place");
    let dom = rbx_binary::from_reader(place_file).expect("parse rbxl");
    let root = dom.root_ref();

    let rs = child_named(&dom, root, "ReplicatedStorage").expect("ReplicatedStorage");
    let sss = child_named(&dom, root, "ServerScriptService").expect("ServerScriptService");
    let sp = child_named(&dom, root, "StarterPlayer").expect("StarterPlayer");
    let sps = child_named(&dom, sp, "StarterPlayerScripts").expect("StarterPlayerScripts");
    let ws = child_named(&dom, root, "Workspace").expect("Workspace");

    let rs_cfg = child_named(&dom, rs, ".config").expect("ReplicatedStorage/.config");
    let rs_src = script_source(&dom, rs_cfg).expect("ReplicatedStorage/.config Source");
    assert!(
        rs_src.contains("[\"Vide\"] = \"@game/ReplicatedStorage/Packages/Vide\""),
        "{rs_src}"
    );
    assert!(
        rs_src.contains("[\"shared\"] = \"@game/ReplicatedStorage/Shared\""),
        "{rs_src}"
    );
    assert!(
        rs_src.contains("[\"client\"] = \"@game/StarterPlayer/StarterPlayerScripts/Client\""),
        "{rs_src}"
    );

    let sss_cfg = child_named(&dom, sss, ".config").expect("ServerScriptService/.config");
    assert_eq!(script_source(&dom, sss_cfg), Some(rs_src));

    // Inside StarterPlayerScripts, @client uses a relative path so it resolves
    // inside Players.LocalPlayer.PlayerScripts after Roblox clones it.
    let sps_cfg = child_named(&dom, sps, ".config").expect("StarterPlayerScripts/.config");
    let sps_src = script_source(&dom, sps_cfg).expect("StarterPlayerScripts/.config Source");
    assert!(sps_src.contains("[\"client\"] = \"./Client\""), "{sps_src}");
    assert!(
        sps_src.contains("[\"Vide\"] = \"@game/ReplicatedStorage/Packages/Vide\""),
        "{sps_src}"
    );

    // StarterPlayer itself and scriptless Workspace do not get a .config.
    assert!(child_named(&dom, sp, ".config").is_none());
    assert!(child_named(&dom, ws, ".config").is_none());
}

#[cfg(unix)]
#[test]
fn editor_lsp_resolves_project_and_package_aliases() {
    let project = setup_project();
    let file = "src/client/App.luau";
    project.write(
        file,
        "--!strict\n\
         local Vide = require(\"@Vide\")\n\
         local appStore = require(\"@client/stores/appStore\")\n\
         local count: Vide.Source<number> = Vide.source(appStore.getCount())\n\
         return count\n",
    );

    let check = |project: &Project, file: &str| -> String {
        let uri = |path: &std::path::Path| {
            let path = path.canonicalize().expect("path");
            format!("file://{}", path.display())
        };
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
                    return format!("{seen}{}", message["result"]);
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
        let result = answer(2);
        let _ = child.kill();
        let _ = child.wait();
        result
    };

    let clean = check(&project, file);
    assert!(!clean.contains("TypeError"), "{clean}");
    assert!(!clean.contains("Unknown require"), "{clean}");

    project.write(
        file,
        "--!strict\n\
         local Vide = require(\"@Vide\")\n\
         local appStore = require(\"@client/stores/appStore\")\n\
         local bad: Vide.Source<string> = Vide.source(appStore.getCount())\n\
         return bad\n",
    );
    let broken = check(&project, file);
    assert!(broken.contains("TypeError"), "{broken}");
}
