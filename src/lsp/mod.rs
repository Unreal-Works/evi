mod discovery;
mod document;

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;
use std::thread;

use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

use crate::config::EviConfig;
use crate::lsp::discovery::{
    DiscoveredProject, discover_projects, file_uri_to_path, normalize_uri, path_to_file_uri,
};
use crate::lsp::document::{
    DocumentStore, PositionEncoding, Range, byte_offset_to_position, position_to_byte_offset,
};
use crate::tools::luau_lsp::{
    fflag_pair, has_flag, materialize_roblox_definitions, resolved_base_luaurc, resolved_fflags,
};
use crate::tools::selene::{SeleneRunner, Severity};
use crate::tools::stylua::{StyluaRange, StyluaRunner};

enum Event {
    FromClient(Value),
    ClientClosed,
    FromServer(Value),
    ServerClosed,
}

struct PendingConfigRequest {
    scope_uris: Vec<Option<String>>,
}

struct ProxyState {
    projects_by_uri: HashMap<String, DiscoveredProject>,
    container_uris: HashSet<String>,
    pending_config_requests: HashMap<Value, PendingConfigRequest>,
    initialize_id: Option<Value>,
    position_encoding: PositionEncoding,
    base_config: Option<Map<String, Value>>,
    documents: DocumentStore,
    selene_enabled: bool,
    selene: SeleneRunner,
    stylua_enabled: bool,
    stylua: StyluaRunner,
    luau_push_diags: HashMap<String, Vec<Value>>,
    selene_diags: HashMap<String, Vec<Value>>,
    rojo_enabled: bool,
    exe_path: PathBuf,
    /// FFlags from the evi.toml in the working directory, if any.
    config_flags: Vec<String>,
}

impl ProxyState {
    fn new(config: &EviConfig, exe_path: PathBuf) -> Self {
        Self {
            projects_by_uri: HashMap::new(),
            container_uris: HashSet::new(),
            pending_config_requests: HashMap::new(),
            initialize_id: None,
            position_encoding: PositionEncoding::Utf16,
            base_config: None,
            documents: DocumentStore::default(),
            selene_enabled: config.tools.selene.enabled,
            selene: SeleneRunner::default(),
            stylua_enabled: config.tools.stylua.enabled,
            stylua: StyluaRunner::default(),
            luau_push_diags: HashMap::new(),
            selene_diags: HashMap::new(),
            rojo_enabled: config.tools.rojo.enabled,
            exe_path,
            config_flags: resolved_fflags(&config.luau_lsp()),
        }
    }

    fn project_for_file(&self, file_path: &Path) -> Option<&DiscoveredProject> {
        self.projects_by_uri
            .values()
            .filter(|project| file_path.starts_with(&project.root))
            .max_by_key(|project| project.root.as_os_str().len())
    }

    fn ensure_sourcemap(&self, project: &DiscoveredProject, force: bool) {
        if !self.rojo_enabled {
            return;
        }
        if !force && sourcemap_is_fresh(project) {
            return;
        }
        let status = Command::new(&self.exe_path)
            .args([
                "tool",
                "rojo",
                "sourcemap",
                &project.project_file.display().to_string(),
                "-o",
                &project.sourcemap_path.display().to_string(),
                "--include-non-scripts",
            ])
            .env(crate::launcher::SKIP_ENV, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .status();

        match status {
            Ok(status) if status.success() => {
                crate::commands::describe_injected(&project.sourcemap_path, &project.jest_path);
                tracing::debug!(
                    project = %project.name,
                    sourcemap = %project.sourcemap_path.display(),
                    "updated sourcemap"
                );
            }
            Ok(status) => {
                tracing::warn!(
                    project = %project.name,
                    %status,
                    "failed to generate sourcemap"
                );
            }
            Err(err) => {
                tracing::warn!(
                    project = %project.name,
                    %err,
                    "failed to spawn sourcemap generator"
                );
            }
        }
    }

    fn handle_initialize(&mut self, msg: &mut Value) {
        self.initialize_id = msg.get("id").cloned();

        let Some(params) = msg.get_mut("params").and_then(Value::as_object_mut) else {
            return;
        };

        let mut root_paths = Vec::new();
        let mut existing_uris = HashSet::new();

        if let Some(folders) = params.get("workspaceFolders").and_then(Value::as_array) {
            for folder in folders {
                if let Some(uri) = folder.get("uri").and_then(Value::as_str) {
                    let normalized = normalize_uri(uri);
                    existing_uris.insert(normalized);
                    if let Some(path) = file_uri_to_path(uri) {
                        root_paths.push(path);
                    }
                }
            }
        } else if let Some(root_uri) = params.get("rootUri").and_then(Value::as_str) {
            let normalized = normalize_uri(root_uri);
            existing_uris.insert(normalized);
            if let Some(path) = file_uri_to_path(root_uri) {
                root_paths.push(path);
            }
        }

        if root_paths.is_empty() {
            if let Ok(cwd) = std::env::current_dir() {
                existing_uris.insert(path_to_file_uri(&cwd));
                root_paths.push(cwd);
            }
        }

        let discovered = discover_projects(&root_paths);
        tracing::debug!(count = discovered.len(), "discovered nested projects");

        // The editor sends FFlags in initializationOptions, and luau-lsp applies
        // those over command-line flags. Write evi.toml's flags there so the
        // editor type-checks with the same flags as `evi analyze`.
        let include_cwd =
            discovered.is_empty() || Path::new(crate::config::DEFAULT_CONFIG_FILE).is_file();
        let cwd_source = include_cwd.then_some(("evi.toml", self.config_flags.as_slice()));
        let sources = cwd_source.into_iter().chain(
            discovered
                .iter()
                .map(|p| (p.name.as_str(), p.luau_lsp_flags.as_slice())),
        );
        let project_flags = collect_project_fflags(sources);
        apply_project_fflags(params, &project_flags);

        for project in &discovered {
            self.ensure_sourcemap(project, false);
            self.projects_by_uri
                .insert(project.root_uri.clone(), project.clone());
        }

        for uri in &existing_uris {
            if !self.projects_by_uri.contains_key(uri) {
                self.container_uris.insert(uri.clone());
            }
        }

        // Inject discovered projects as workspaceFolders so luau-lsp gives each
        // project its own isolated WorkspaceFolder and sourcemap.
        let mut folders = params
            .get("workspaceFolders")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_else(|| {
                existing_uris
                    .iter()
                    .map(|uri| {
                        let name = file_uri_to_path(uri)
                            .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
                            .unwrap_or_else(|| "root".to_string());
                        json!({ "uri": uri, "name": name })
                    })
                    .collect()
            });

        let mut present_in_list: HashSet<String> = folders
            .iter()
            .filter_map(|f| f.get("uri").and_then(Value::as_str).map(normalize_uri))
            .collect();

        for project in &discovered {
            if present_in_list.insert(project.root_uri.clone()) {
                folders.push(json!({
                    "uri": project.root_uri,
                    "name": project.name,
                }));
            }
        }

        params.insert("workspaceFolders".to_string(), Value::Array(folders));
    }

    fn handle_initialize_response(&mut self, msg: &mut Value) {
        let Some(capabilities) = msg
            .get_mut("result")
            .and_then(|r| r.get_mut("capabilities"))
            .and_then(Value::as_object_mut)
        else {
            return;
        };

        if let Some(encoding) = capabilities.get("positionEncoding").and_then(Value::as_str) {
            self.position_encoding = if encoding == "utf-8" {
                PositionEncoding::Utf8
            } else {
                PositionEncoding::Utf16
            };
        }

        if self.stylua_enabled {
            capabilities.insert("documentFormattingProvider".to_string(), Value::Bool(true));
            capabilities.insert(
                "documentRangeFormattingProvider".to_string(),
                Value::Bool(true),
            );
        }
    }

    fn handle_formatting_request(&mut self, msg: &Value, is_range: bool) -> Option<Value> {
        let id = msg.get("id")?.clone();
        let params = msg.get("params")?;
        let uri = params
            .get("textDocument")
            .and_then(|td| td.get("uri"))
            .and_then(Value::as_str)?;

        let result = self.format_document(uri, is_range.then(|| params.get("range")).flatten());
        Some(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        }))
    }

    fn format_document(&mut self, uri: &str, range_value: Option<&Value>) -> Value {
        let Some(path) = file_uri_to_path(uri) else {
            return Value::Null;
        };
        if !is_lua_file(&path) {
            return Value::Null;
        }
        let Some(text) = self.documents.get(uri) else {
            return Value::Null;
        };

        let stylua_range = range_value.and_then(|val| {
            let range = serde_json::from_value::<Range>(val.clone()).ok()?;
            let start = position_to_byte_offset(text, range.start, self.position_encoding);
            let end = position_to_byte_offset(text, range.end, self.position_encoding);
            Some(StyluaRange::from_values(Some(start), Some(end)))
        });

        match self.stylua.format_text(&path, text, stylua_range) {
            Ok(Some(formatted)) => {
                match minimal_text_edit(text, &formatted, self.position_encoding) {
                    Some(edit) => Value::Array(vec![edit]),
                    None => Value::Array(Vec::new()),
                }
            }
            Ok(None) => Value::Array(Vec::new()),
            Err(err) => {
                tracing::warn!(path = %path.display(), %err, "stylua failed for file");
                Value::Null
            }
        }
    }

    fn record_config_request(&mut self, msg: &Value) {
        let Some(id) = msg.get("id").cloned() else {
            return;
        };
        let scope_uris = msg
            .get("params")
            .and_then(|p| p.get("items"))
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .map(|item| {
                        item.get("scopeUri")
                            .and_then(Value::as_str)
                            .map(normalize_uri)
                    })
                    .collect()
            })
            .unwrap_or_default();
        self.pending_config_requests
            .insert(id, PendingConfigRequest { scope_uris });
    }

    fn rewrite_config_response(&mut self, msg: &mut Value) {
        let Some(id) = msg.get("id").cloned() else {
            return;
        };
        let Some(pending) = self.pending_config_requests.remove(&id) else {
            return;
        };
        let Some(results) = msg.get_mut("result").and_then(Value::as_array_mut) else {
            return;
        };

        // First capture any global or root object so injected folders inherit user settings.
        for (scope, value) in pending.scope_uris.iter().zip(results.iter()) {
            if scope.is_none() {
                if let Some(obj) = value.as_object() {
                    self.base_config = Some(obj.clone());
                }
            }
        }
        if self.base_config.is_none() {
            for value in results.iter() {
                if let Some(obj) = value.as_object() {
                    self.base_config = Some(obj.clone());
                    break;
                }
            }
        }

        for (scope, value) in pending.scope_uris.iter().zip(results.iter_mut()) {
            let Some(uri) = scope else {
                continue;
            };

            if let Some(project) = self.projects_by_uri.get(uri) {
                let mut obj = value
                    .as_object()
                    .cloned()
                    .or_else(|| self.base_config.clone())
                    .unwrap_or_default();
                let sourcemap = obj
                    .entry("sourcemap".to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(sm) = sourcemap.as_object_mut() {
                    sm.insert("enabled".to_string(), Value::Bool(true));
                    sm.insert("autogenerate".to_string(), Value::Bool(false));
                    sm.insert(
                        "sourcemapFile".to_string(),
                        Value::String(project.sourcemap_file_name.clone()),
                    );
                }
                let mut ignore_globs: Vec<String> = obj
                    .get("ignoreGlobs")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_else(|| vec!["**/_Index/**".to_string()]);
                for glob in &project.luau_lsp_ignore {
                    if !ignore_globs.contains(glob) {
                        ignore_globs.push(glob.clone());
                    }
                }
                obj.insert(
                    "ignoreGlobs".to_string(),
                    Value::Array(ignore_globs.into_iter().map(Value::String).collect()),
                );
                *value = Value::Object(obj);
            } else if self.container_uris.contains(uri) {
                let mut obj = value.as_object().cloned().unwrap_or_default();
                let sourcemap = obj
                    .entry("sourcemap".to_string())
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Some(sm) = sourcemap.as_object_mut() {
                    sm.insert("enabled".to_string(), Value::Bool(false));
                    sm.insert("autogenerate".to_string(), Value::Bool(false));
                }
                *value = Value::Object(obj);
            }
        }
    }

    fn lint_document_and_build_notification(&mut self, uri: &str) -> Option<Value> {
        if !self.selene_enabled {
            return None;
        }
        let path = file_uri_to_path(uri)?;
        if !is_lua_file(&path) {
            return None;
        }
        let text = self.documents.get(uri)?;
        let diags = match self.selene.lint_text(&path, text) {
            Ok(items) => items
                .into_iter()
                .map(|item| {
                    let start =
                        byte_offset_to_position(text, item.start_byte, self.position_encoding);
                    let end = byte_offset_to_position(text, item.end_byte, self.position_encoding);
                    let severity = match item.severity {
                        Severity::Error => 1,
                        Severity::Warning => 2,
                        Severity::Allow => 4,
                    };
                    let message = if item.notes.is_empty() {
                        item.message
                    } else {
                        format!("{}\n{}", item.message, item.notes.join("\n"))
                    };
                    json!({
                        "range": { "start": start, "end": end },
                        "severity": severity,
                        "code": item.code,
                        "source": "selene",
                        "message": message,
                    })
                })
                .collect(),
            Err(err) => {
                tracing::warn!(path = %path.display(), %err, "selene failed for file");
                return None;
            }
        };

        self.selene_diags.insert(uri.to_string(), diags);
        Some(self.build_merged_diagnostics(uri, None))
    }

    fn build_merged_diagnostics(&self, uri: &str, version: Option<&Value>) -> Value {
        let mut combined = Vec::new();
        if let Some(luau) = self.luau_push_diags.get(uri) {
            combined.extend(luau.iter().cloned());
        }
        if let Some(selene) = self.selene_diags.get(uri) {
            combined.extend(selene.iter().cloned());
        }

        let mut params = Map::new();
        params.insert("uri".to_string(), Value::String(uri.to_string()));
        if let Some(version) = version {
            params.insert("version".to_string(), version.clone());
        }
        params.insert("diagnostics".to_string(), Value::Array(combined));

        json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": params,
        })
    }
}

pub fn run_proxy(config: &EviConfig, args: &[String]) -> Result<()> {
    let exe_path = std::env::current_exe().context("failed to resolve current evi executable")?;
    let mut child_args = vec![
        "tool".to_string(),
        "luau-lsp".to_string(),
        "lsp".to_string(),
    ];

    let has_definitions = args.iter().any(|arg| {
        arg == "--definitions"
            || arg.starts_with("--definitions=")
            || arg.starts_with("--definitions:")
    });
    if !has_definitions {
        if let Ok(defs_path) = materialize_roblox_definitions() {
            child_args.push(format!("--definitions={}", defs_path.display()));
        }
    }
    if !has_flag(args, "--base-luaurc") {
        if let Some(luaurc) = workspace_luaurc(config)? {
            child_args.push(format!("--base-luaurc={}", luaurc.display()));
        }
    }
    child_args.extend_from_slice(args);

    let mut child = Command::new(&exe_path)
        .args(&child_args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .with_context(|| format!("failed to spawn {}", exe_path.display()))?;

    let child_stdin = child.stdin.take().context("missing child stdin")?;
    let child_stdout = child.stdout.take().context("missing child stdout")?;

    let (tx, rx) = mpsc::channel();
    spawn_reader_thread(
        io::stdin(),
        tx.clone(),
        Event::FromClient,
        Event::ClientClosed,
    );
    spawn_reader_thread(child_stdout, tx, Event::FromServer, Event::ServerClosed);

    let mut to_server = BufWriter::new(child_stdin);
    let mut to_client = BufWriter::new(io::stdout());
    let mut state = ProxyState::new(config, exe_path);

    let result = event_loop(&rx, &mut state, &mut to_server, &mut to_client);

    drop(to_server);
    let _ = wait_child(&mut child);
    result
}

/// The `.luaurc` that the language server starts from. It takes only one, so when
/// the working directory has several projects, the first one decides. A `.luaurc`
/// file in a project still goes on top.
fn workspace_luaurc(config: &EviConfig) -> Result<Option<PathBuf>> {
    let cwd = std::env::current_dir().context("failed to get the working directory")?;
    let projects = discover_projects(std::slice::from_ref(&cwd));
    let include_cwd =
        projects.is_empty() || Path::new(crate::config::DEFAULT_CONFIG_FILE).is_file();
    let luau_lsp = config.luau_lsp();
    let mut sources = include_cwd
        .then_some((cwd.as_path(), &luau_lsp))
        .into_iter()
        .chain(projects.iter().map(|p| (p.root.as_path(), &p.luau_lsp)));

    let Some((root, first)) = sources.next() else {
        return Ok(None);
    };
    let luaurc = resolved_base_luaurc(&first.settings, root, &first.src_dirs)?;
    for (other_root, other) in sources {
        if resolved_base_luaurc(&other.settings, other_root, &other.src_dirs)? != luaurc {
            tracing::warn!(
                used = %root.display(),
                ignored = %other_root.display(),
                "projects have different Luau settings in evi.toml, but the language server can only use one; a .luaurc file in the project still works"
            );
        }
    }
    Ok(luaurc)
}

fn event_loop(
    rx: &mpsc::Receiver<Event>,
    state: &mut ProxyState,
    to_server: &mut BufWriter<impl Write>,
    to_client: &mut BufWriter<impl Write>,
) -> Result<()> {
    for event in rx {
        match event {
            Event::ClientClosed => break,
            Event::ServerClosed => break,
            Event::FromClient(mut msg) => {
                let method = msg
                    .get("method")
                    .and_then(Value::as_str)
                    .map(str::to_string);
                let mut post_to_client = Vec::new();
                let mut post_to_server = Vec::new();

                if let Some(method) = method.as_deref() {
                    match method {
                        "textDocument/formatting" | "textDocument/rangeFormatting" => {
                            if state.stylua_enabled {
                                let is_range = method == "textDocument/rangeFormatting";
                                if let Some(response) =
                                    state.handle_formatting_request(&msg, is_range)
                                {
                                    write_lsp_message(to_client, &response)?;
                                }
                                continue;
                            }
                        }
                        "initialize" => {
                            state.handle_initialize(&mut msg);
                        }
                        "textDocument/didOpen" => {
                            if let Some(td) = msg.get("params").and_then(|p| p.get("textDocument"))
                            {
                                if let (Some(uri), Some(text)) = (
                                    td.get("uri").and_then(Value::as_str),
                                    td.get("text").and_then(Value::as_str),
                                ) {
                                    state.documents.open(uri.to_string(), text.to_string());
                                    if let Some(notif) =
                                        state.lint_document_and_build_notification(uri)
                                    {
                                        post_to_client.push(notif);
                                    }
                                }
                            }
                        }
                        "textDocument/didChange" => {
                            if let Some(params) = msg.get("params") {
                                if let Some(uri) = params
                                    .get("textDocument")
                                    .and_then(|td| td.get("uri"))
                                    .and_then(Value::as_str)
                                {
                                    if let Some(changes) =
                                        params.get("contentChanges").and_then(Value::as_array)
                                    {
                                        for change in changes {
                                            let Some(text) =
                                                change.get("text").and_then(Value::as_str)
                                            else {
                                                continue;
                                            };
                                            let range = change.get("range").and_then(|r| {
                                                serde_json::from_value::<Range>(r.clone()).ok()
                                            });
                                            state.documents.apply_change(
                                                uri,
                                                range,
                                                text,
                                                state.position_encoding,
                                            );
                                        }
                                    }
                                    if let Some(notif) =
                                        state.lint_document_and_build_notification(uri)
                                    {
                                        post_to_client.push(notif);
                                    }
                                }
                            }
                        }
                        "textDocument/didSave" => {
                            if let Some(uri) = msg
                                .get("params")
                                .and_then(|p| p.get("textDocument"))
                                .and_then(|td| td.get("uri"))
                                .and_then(Value::as_str)
                            {
                                if let Some(path) = file_uri_to_path(uri) {
                                    if is_project_file(&path) {
                                        if let Some(project) =
                                            state.project_for_file(&path).cloned()
                                        {
                                            state.ensure_sourcemap(&project, true);
                                            post_to_server
                                                .push(sourcemap_changed_notification(&project));
                                        }
                                    }
                                }
                                if let Some(notif) = state.lint_document_and_build_notification(uri)
                                {
                                    post_to_client.push(notif);
                                }
                            }
                        }
                        "textDocument/didClose" => {
                            if let Some(uri) = msg
                                .get("params")
                                .and_then(|p| p.get("textDocument"))
                                .and_then(|td| td.get("uri"))
                                .and_then(Value::as_str)
                            {
                                state.documents.close(uri);
                                if state.selene_diags.remove(uri).is_some() {
                                    post_to_client.push(state.build_merged_diagnostics(uri, None));
                                }
                            }
                        }
                        "workspace/didChangeWatchedFiles" => {
                            let mut refreshed = HashSet::new();
                            if let Some(changes) = msg
                                .get("params")
                                .and_then(|p| p.get("changes"))
                                .and_then(Value::as_array)
                            {
                                for change in changes {
                                    let Some(uri) = change.get("uri").and_then(Value::as_str)
                                    else {
                                        continue;
                                    };
                                    let change_type =
                                        change.get("type").and_then(Value::as_u64).unwrap_or(2);
                                    let Some(path) = file_uri_to_path(uri) else {
                                        continue;
                                    };
                                    if path.file_name().and_then(|n| n.to_str())
                                        == Some("sourcemap.json")
                                    {
                                        continue;
                                    }
                                    let structural = change_type == 1 || change_type == 3;
                                    if is_project_file(&path) || (structural && is_lua_file(&path))
                                    {
                                        if let Some(project) =
                                            state.project_for_file(&path).cloned()
                                        {
                                            if refreshed.insert(project.root_uri.clone()) {
                                                state.ensure_sourcemap(&project, true);
                                                post_to_server
                                                    .push(sourcemap_changed_notification(&project));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                } else {
                    state.rewrite_config_response(&mut msg);
                }

                write_lsp_message(to_server, &msg)?;
                for extra in post_to_server {
                    write_lsp_message(to_server, &extra)?;
                }
                for extra in post_to_client {
                    write_lsp_message(to_client, &extra)?;
                }

                if method.as_deref() == Some("exit") {
                    break;
                }
            }
            Event::FromServer(mut msg) => {
                let method = msg.get("method").and_then(Value::as_str);

                if method == Some("workspace/configuration") {
                    state.record_config_request(&msg);
                    write_lsp_message(to_client, &msg)?;
                    continue;
                }

                if method == Some("textDocument/publishDiagnostics") {
                    if let Some(params) = msg.get("params") {
                        if let (Some(uri), Some(diags)) = (
                            params.get("uri").and_then(Value::as_str),
                            params.get("diagnostics").and_then(Value::as_array),
                        ) {
                            state.luau_push_diags.insert(uri.to_string(), diags.clone());
                            let merged = state.build_merged_diagnostics(uri, params.get("version"));
                            write_lsp_message(to_client, &merged)?;
                            continue;
                        }
                    }
                }

                if method.is_none()
                    && state.initialize_id.is_some()
                    && msg.get("id") == state.initialize_id.as_ref()
                {
                    state.handle_initialize_response(&mut msg);
                }

                write_lsp_message(to_client, &msg)?;
            }
        }
    }

    Ok(())
}

/// Merge `--flag:KEY=VALUE` args from several evi.toml files, in priority
/// order. luau-lsp has one set of FFlags per server, so when sources disagree
/// the first one wins and the conflict is logged.
fn collect_project_fflags<'a>(
    sources: impl IntoIterator<Item = (&'a str, &'a [String])>,
) -> Vec<(String, String)> {
    let mut merged: Vec<(String, String)> = Vec::new();
    let mut origin: HashMap<String, &'a str> = HashMap::new();

    for (source, args) in sources {
        for arg in args {
            let Some((name, value)) = fflag_pair(arg) else {
                continue;
            };
            match merged.iter().find(|(existing, _)| existing == name) {
                Some((_, kept)) if kept != value => {
                    tracing::warn!(
                        flag = name,
                        kept = %kept,
                        kept_from = origin.get(name).copied().unwrap_or("?"),
                        ignored = value,
                        ignored_from = source,
                        "conflicting luau-lsp FFlag across evi.toml files; the language server can only use one value"
                    );
                }
                Some(_) => {}
                None => {
                    origin.insert(name.to_string(), source);
                    merged.push((name.to_string(), value.to_string()));
                }
            }
        }
    }

    merged
}

/// Write FFlags into `initializationOptions.fflags`, overriding client values.
fn apply_project_fflags(params: &mut Map<String, Value>, flags: &[(String, String)]) {
    if flags.is_empty() {
        return;
    }

    let options = params
        .entry("initializationOptions".to_string())
        .or_insert_with(|| json!({}));
    if !options.is_object() {
        *options = json!({});
    }
    let Some(fflags) = options.as_object_mut().map(|options| {
        options
            .entry("fflags".to_string())
            .or_insert_with(|| json!({}))
    }) else {
        return;
    };
    if !fflags.is_object() {
        *fflags = json!({});
    }
    let Some(fflags) = fflags.as_object_mut() else {
        return;
    };

    for (name, value) in flags {
        if let Some(previous) = fflags.get(name).and_then(Value::as_str) {
            if previous != value {
                tracing::debug!(
                    flag = %name,
                    client = previous,
                    evi = %value,
                    "evi.toml overrides editor FFlag"
                );
            }
        }
        fflags.insert(name.clone(), Value::String(value.clone()));
    }
    tracing::debug!(?flags, "applied evi.toml luau-lsp FFlags");
}

fn sourcemap_is_fresh(project: &DiscoveredProject) -> bool {
    let Ok(sm_meta) = std::fs::metadata(&project.sourcemap_path) else {
        return false;
    };
    let Ok(proj_meta) = std::fs::metadata(&project.project_file) else {
        return true;
    };
    match (sm_meta.modified(), proj_meta.modified()) {
        (Ok(sm_time), Ok(proj_time)) => sm_time >= proj_time,
        _ => true,
    }
}

fn sourcemap_changed_notification(project: &DiscoveredProject) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "workspace/didChangeWatchedFiles",
        "params": {
            "changes": [
                {
                    "uri": path_to_file_uri(&project.sourcemap_path),
                    "type": 2
                }
            ]
        }
    })
}

fn is_lua_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("lua" | "luau")
    )
}

fn is_project_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".project.json"))
}

fn spawn_reader_thread<R>(
    reader: R,
    tx: mpsc::Sender<Event>,
    on_msg: fn(Value) -> Event,
    on_eof: Event,
) where
    R: Read + Send + 'static,
{
    thread::spawn(move || {
        let mut buf = BufReader::new(reader);
        while let Ok(Some(msg)) = read_lsp_message(&mut buf) {
            if tx.send(on_msg(msg)).is_err() {
                break;
            }
        }
        let _ = tx.send(on_eof);
    });
}

fn read_lsp_message(reader: &mut impl BufRead) -> io::Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();

    loop {
        line.clear();
        let bytes = reader.read_line(&mut line)?;
        if bytes == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some((name, value)) = trimmed.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse::<usize>().ok();
            }
        }
    }

    let Some(length) = content_length else {
        return Ok(None);
    };

    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    let value = serde_json::from_slice(&body)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    Ok(Some(value))
}

fn write_lsp_message(writer: &mut BufWriter<impl Write>, msg: &Value) -> Result<()> {
    let body = serde_json::to_vec(msg)?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(&body)?;
    writer.flush()?;
    Ok(())
}

fn wait_child(child: &mut Child) -> Result<()> {
    let _ = child.wait()?;
    Ok(())
}

fn minimal_text_edit(original: &str, formatted: &str, encoding: PositionEncoding) -> Option<Value> {
    if original == formatted {
        return None;
    }

    let orig_bytes = original.as_bytes();
    let fmt_bytes = formatted.as_bytes();
    let max_prefix = orig_bytes.len().min(fmt_bytes.len());

    let mut prefix = 0;
    while prefix < max_prefix && orig_bytes[prefix] == fmt_bytes[prefix] {
        prefix += 1;
    }
    while prefix > 0
        && (!original.is_char_boundary(prefix)
            || !formatted.is_char_boundary(prefix)
            || splits_crlf(orig_bytes, prefix)
            || splits_crlf(fmt_bytes, prefix))
    {
        prefix -= 1;
    }

    let max_suffix = max_prefix - prefix;
    let mut suffix = 0;
    while suffix < max_suffix
        && orig_bytes[orig_bytes.len() - 1 - suffix] == fmt_bytes[fmt_bytes.len() - 1 - suffix]
    {
        suffix += 1;
    }
    while suffix > 0
        && (!original.is_char_boundary(orig_bytes.len() - suffix)
            || !formatted.is_char_boundary(fmt_bytes.len() - suffix)
            || splits_crlf(orig_bytes, orig_bytes.len() - suffix)
            || splits_crlf(fmt_bytes, fmt_bytes.len() - suffix))
    {
        suffix -= 1;
    }

    let orig_end = orig_bytes.len() - suffix;
    let fmt_end = fmt_bytes.len() - suffix;
    let start = byte_offset_to_position(original, prefix, encoding);
    let end = byte_offset_to_position(original, orig_end, encoding);

    Some(json!({
        "range": { "start": start, "end": end },
        "newText": &formatted[prefix..fmt_end],
    }))
}

fn splits_crlf(bytes: &[u8], offset: usize) -> bool {
    offset > 0 && offset < bytes.len() && bytes[offset - 1] == b'\r' && bytes[offset] == b'\n'
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_edit(original: &str, edit: &Value, encoding: PositionEncoding) -> String {
        let range: Range = serde_json::from_value(edit["range"].clone()).unwrap();
        let new_text = edit["newText"].as_str().unwrap();
        let start = position_to_byte_offset(original, range.start, encoding);
        let end = position_to_byte_offset(original, range.end, encoding);
        let mut out = original.to_string();
        out.replace_range(start..end, new_text);
        out
    }

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn project_fflags_merge_first_wins() {
        let cwd = strings(&["--flag:LuauSolverV2=true"]);
        let a = strings(&[
            "--flag:LuauSolverV2=false",
            "--flag:LuauFoo=1",
            "--no-flags-enabled",
        ]);
        let b = strings(&["--flag:LuauFoo=1", "--flag:LuauBar=true"]);
        let merged = collect_project_fflags([
            ("evi.toml", cwd.as_slice()),
            ("a", a.as_slice()),
            ("b", b.as_slice()),
        ]);
        assert_eq!(
            merged,
            vec![
                ("LuauSolverV2".to_string(), "true".to_string()),
                ("LuauFoo".to_string(), "1".to_string()),
                ("LuauBar".to_string(), "true".to_string()),
            ]
        );
    }

    #[test]
    fn project_fflags_override_initialization_options() {
        let flags = vec![("LuauSolverV2".to_string(), "true".to_string())];

        // No initializationOptions at all.
        let mut params = Map::new();
        apply_project_fflags(&mut params, &flags);
        assert_eq!(
            params["initializationOptions"],
            json!({ "fflags": { "LuauSolverV2": "true" } })
        );

        // Client-synced flags are kept, but evi.toml wins on conflicts.
        let mut params = json!({
            "initializationOptions": {
                "fflags": { "LuauSolverV2": "false", "LuauOther": "true" },
                "extra": 1
            }
        })
        .as_object()
        .unwrap()
        .clone();
        apply_project_fflags(&mut params, &flags);
        assert_eq!(
            params["initializationOptions"],
            json!({
                "fflags": { "LuauSolverV2": "true", "LuauOther": "true" },
                "extra": 1
            })
        );

        // Nothing configured: params are left untouched.
        let mut params = Map::new();
        apply_project_fflags(&mut params, &[]);
        assert!(params.is_empty());
    }

    #[test]
    fn minimal_edit_handles_middle_change_and_noop() {
        assert!(
            minimal_text_edit("local x = 1\n", "local x = 1\n", PositionEncoding::Utf16).is_none()
        );

        let original = "local a = 1\nlocal   b   =   2\nlocal c = 3\n";
        let formatted = "local a = 1\nlocal b = 2\nlocal c = 3\n";
        let edit = minimal_text_edit(original, formatted, PositionEncoding::Utf16).unwrap();
        assert_eq!(
            apply_edit(original, &edit, PositionEncoding::Utf16),
            formatted
        );
        assert_eq!(edit["range"]["start"]["line"], 1);
    }

    #[test]
    fn minimal_edit_preserves_utf16_and_crlf_boundaries() {
        let original = "local s = \"😀\"  \r\n";
        let formatted = "local s = \"😀\"\n";
        let edit = minimal_text_edit(original, formatted, PositionEncoding::Utf16).unwrap();
        assert_eq!(
            apply_edit(original, &edit, PositionEncoding::Utf16),
            formatted
        );

        let crlf_orig = "a\r\nb";
        let lf_fmt = "a\nb";
        let edit = minimal_text_edit(crlf_orig, lf_fmt, PositionEncoding::Utf16).unwrap();
        assert_eq!(edit["range"]["start"], json!({ "line": 0, "character": 1 }));
        assert_eq!(edit["range"]["end"], json!({ "line": 1, "character": 0 }));
        assert_eq!(edit["newText"], "\n");
        assert_eq!(
            apply_edit(crlf_orig, &edit, PositionEncoding::Utf16),
            lf_fmt
        );
    }
}
