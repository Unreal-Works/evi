mod changes;
mod discovery;
mod document;
mod server;
mod sourcemaps;

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufWriter, Write};
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Instant;

use anyhow::{Context, Result};
use serde_json::{Map, Value, json};

use crate::config::EviConfig;
use crate::lsp::changes::PendingChanges;
use crate::lsp::discovery::{
    DiscoveredProject, discover_projects, file_uri_to_path, normalize_uri, path_to_file_uri,
};
use crate::lsp::document::{
    Document, DocumentStore, PositionEncoding, Range, byte_offset_to_position,
    position_to_byte_offset,
};
use crate::lsp::server::{Server, ServerCommand, spawn_reader, write_message};
use crate::lsp::sourcemaps::Sourcemaps;
use crate::tools::luau_lsp::{
    fflag_pair, has_flag, materialize_roblox_definitions, resolved_base_luaurc, resolved_fflags,
};
use crate::tools::selene::{SeleneRunner, Severity};
use crate::tools::stylua::{StyluaRange, StyluaRunner};

/// The ID under which a new server is initialized, which the editor never sees.
const REPLAY_ID: &str = "evi-initialize";

pub enum Event {
    FromClient(Value),
    ClientClosed,
    /// Carries the generation of the server.
    FromServer(u64, Value),
    ServerClosed(u64),
    SourcemapsUpdated,
}

/// What the editor said it can do.
#[derive(Default)]
struct ClientSupport {
    configuration: bool,
    /// It asks for diagnostics, instead of waiting for them.
    pull_diagnostics: bool,
    watched_files: bool,
    relative_patterns: bool,
    /// The requests it takes to ask for something again.
    refresh: Vec<&'static str>,
}

impl ClientSupport {
    fn new(capabilities: &Value) -> Self {
        let workspace = &capabilities["workspace"];
        let refresh = [
            ("diagnostics", DIAGNOSTIC_REFRESH),
            ("inlayHint", "workspace/inlayHint/refresh"),
            ("semanticTokens", "workspace/semanticTokens/refresh"),
        ];
        Self {
            configuration: workspace["configuration"] == true,
            pull_diagnostics: !capabilities["textDocument"]["diagnostic"].is_null(),
            watched_files: workspace["didChangeWatchedFiles"]["dynamicRegistration"] == true,
            relative_patterns: workspace["didChangeWatchedFiles"]["relativePatternSupport"] == true,
            refresh: refresh
                .into_iter()
                .filter(|(name, _)| workspace[name]["refreshSupport"] == true)
                .map(|(_, method)| method)
                .collect(),
        }
    }
}

const DIAGNOSTIC_REFRESH: &str = "workspace/diagnostic/refresh";

/// A request from the server that the editor hasn't answered.
struct ServerRequest {
    /// Its ID for the server. The editor gets another, as a new server counts from
    /// the start again.
    id: Value,
    /// What it wants the configuration of, if it asks for that.
    config_scopes: Option<Vec<Option<String>>>,
}

/// How the server learns about changes, from the least to the most work.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CatchUp {
    /// It knows already, but the editor has to ask again.
    Refresh,
    /// It reads its configuration and the sourcemaps again.
    Reload,
    /// A new one takes over, for what is only read at the start.
    Restart,
}

/// The `.luaurc` that a server starts from, and what is in it.
type BaseLuaurc = Option<(PathBuf, Option<String>)>;

struct ProxyState {
    /// The configuration file from the command line, if any.
    config_path: Option<PathBuf>,
    /// The editor's own `initialize` request.
    initialize: Option<Value>,
    client: ClientSupport,
    root_paths: Vec<PathBuf>,
    projects_by_uri: HashMap<String, DiscoveredProject>,
    container_uris: HashSet<String>,
    server_requests: HashMap<u64, ServerRequest>,
    /// The editor's requests that the server hasn't answered, with their methods.
    client_requests: HashMap<Value, String>,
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
    sourcemaps: Sourcemaps,
    /// FFlags from the evi.toml in the working directory, if any.
    config_flags: Vec<String>,
    /// The FFlags of the running server.
    flags: Vec<(String, String)>,
    /// The base `.luaurc` of the running server, unless the editor chose one.
    luaurc: BaseLuaurc,
    picks_luaurc: bool,
    pending: PendingChanges,
}

impl ProxyState {
    fn new(config: &EviConfig, config_path: Option<&Path>, sourcemaps: Sourcemaps) -> Self {
        Self {
            config_path: config_path.map(Path::to_path_buf),
            initialize: None,
            client: ClientSupport::default(),
            root_paths: Vec::new(),
            projects_by_uri: HashMap::new(),
            container_uris: HashSet::new(),
            server_requests: HashMap::new(),
            client_requests: HashMap::new(),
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
            sourcemaps,
            config_flags: resolved_fflags(&config.luau_lsp()),
            flags: Vec::new(),
            luaurc: None,
            picks_luaurc: false,
            pending: PendingChanges::default(),
        }
    }

    fn project_for_file(&self, file_path: &Path) -> Option<&DiscoveredProject> {
        self.projects_by_uri
            .values()
            .filter(|project| file_path.starts_with(&project.root))
            .max_by_key(|project| project.root.as_os_str().len())
    }

    fn luaurc_path(&self) -> Option<&Path> {
        self.luaurc.as_ref().map(|(path, _)| path.as_path())
    }

    fn set_projects(&mut self, projects: Vec<DiscoveredProject>) {
        self.projects_by_uri = projects
            .into_iter()
            .map(|project| (project.root_uri.clone(), project))
            .collect();
    }

    /// The FFlags that a server for `projects` needs.
    fn project_flags(&self, projects: &[DiscoveredProject]) -> Vec<(String, String)> {
        let include_cwd =
            projects.is_empty() || Path::new(crate::config::DEFAULT_CONFIG_FILE).is_file();
        let cwd_source = include_cwd.then_some(("evi.toml", self.config_flags.as_slice()));
        collect_project_fflags(
            cwd_source.into_iter().chain(
                projects
                    .iter()
                    .map(|p| (p.name.as_str(), p.luau_lsp_flags.as_slice())),
            ),
        )
    }

    /// Read every evi.toml and look for projects again. Returns whether that takes a
    /// new server.
    fn reload_settings(&mut self) -> bool {
        let config = match EviConfig::load(self.config_path.as_deref()) {
            Ok((config, _)) if config.tools.luau_lsp.enabled => config,
            Ok(_) => return false,
            Err(err) => {
                tracing::warn!("keeping the last settings: {err:#}");
                return false;
            }
        };
        let projects = discover_projects(&self.root_paths);
        // Someone is likely to be in the middle of changing it.
        if self
            .projects_by_uri
            .values()
            .chain(&projects)
            .any(|project| discovery::has_broken_settings(&project.root))
        {
            return false;
        }
        let luaurc = if self.picks_luaurc {
            match workspace_luaurc(&config, false) {
                Ok(luaurc) => luaurc,
                Err(err) => {
                    tracing::warn!("keeping the last settings: {err:#}");
                    return false;
                }
            }
        } else {
            None
        };

        self.selene_enabled = config.tools.selene.enabled;
        self.rojo_enabled = config.tools.rojo.enabled;
        self.config_flags = resolved_fflags(&config.luau_lsp());
        let flags = self.project_flags(&projects);
        let same_projects = projects.len() == self.projects_by_uri.len()
            && projects
                .iter()
                .all(|project| self.projects_by_uri.contains_key(&project.root_uri));
        let restart = !same_projects || flags != self.flags || luaurc != self.luaurc;
        self.flags = flags;
        self.luaurc = luaurc;
        self.set_projects(projects);
        restart
    }

    /// Note what a change on disk makes out of date.
    fn note_change(&mut self, uri: &str, structural: bool) {
        let Some(path) = file_uri_to_path(uri) else {
            return;
        };
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default();
        let is_script = is_lua_file(&path);
        let is_settings = name == crate::config::DEFAULT_CONFIG_FILE
            || is_project_file(&path)
            || self.luaurc.as_ref().is_some_and(|(file, _)| *file == path);
        if is_settings {
            self.pending.settings = true;
        } else if name == "sourcemap.json"
            || path.components().any(|part| part.as_os_str() == ".git")
            // The files in a folder have changes of their own.
            || (!structural && path.is_dir())
        {
            return;
        }

        if is_settings || structural || !is_script {
            if let Some(uri) = self.project_for_file(&path).map(|p| p.root_uri.clone()) {
                self.pending.projects.insert(uri);
            }
            self.pending.files = true;
        } else if self.documents.get(uri).is_none() {
            // The editor asks again by itself for changes to open files.
            self.pending.files = true;
        } else {
            return;
        }
        self.pending.touch();
    }

    /// Keep the `initialize` request in line with the folders in the editor.
    fn change_folders(&mut self, event: &Value) {
        let Some(params) = self
            .initialize
            .as_mut()
            .and_then(|msg| msg.get_mut("params"))
        else {
            return;
        };
        let mut folders = match params["workspaceFolders"].as_array() {
            Some(folders) => folders.clone(),
            None => match params["rootUri"].as_str() {
                Some(root) => vec![json!({ "uri": root, "name": "root" })],
                None => Vec::new(),
            },
        };
        let uri = |folder: &Value| folder["uri"].as_str().map(normalize_uri);
        let list = |name: &str| event[name].as_array().cloned().unwrap_or_default();
        let removed: Vec<_> = list("removed").iter().map(uri).collect();
        folders.retain(|folder| !removed.contains(&uri(folder)));
        folders.extend(list("added"));
        params["workspaceFolders"] = Value::Array(folders);
        self.pending.restart = true;
        self.pending.touch();
    }

    fn configure_sourcemap(&self, project: &DiscoveredProject, sourcemap: &mut Map<String, Value>) {
        // Without Rojo, there may be one from elsewhere.
        let (enabled, file) = if self.rojo_enabled {
            let path = self.sourcemaps.path(project);
            let file = path.to_string_lossy().replace('\\', "/");
            (path.is_file(), file)
        } else {
            (true, project.sourcemap_file_name.clone())
        };
        sourcemap.insert("enabled".to_string(), Value::Bool(enabled));
        sourcemap.insert("autogenerate".to_string(), Value::Bool(false));
        sourcemap.insert("sourcemapFile".to_string(), Value::String(file));
    }

    /// Fit the editor's `initialize` request to the projects in its folders.
    fn prepare_initialize(&mut self, msg: &mut Value) {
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
        self.flags = self.project_flags(&discovered);
        apply_project_fflags(params, &self.flags);
        // evi answers in place of an editor that has no configuration.
        let capabilities = params
            .entry("capabilities".to_string())
            .or_insert_with(|| json!({}));
        capabilities["workspace"]["configuration"] = Value::Bool(true);

        if self.rojo_enabled {
            let missing: Vec<_> = discovered
                .iter()
                .filter(|project| !self.sourcemaps.path(project).is_file())
                .cloned()
                .collect();
            self.sourcemaps.update(&missing);
        }
        self.set_projects(discovered.clone());
        self.root_paths = root_paths;
        self.container_uris.clear();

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

    fn rewrite_config_response(&mut self, scope_uris: &[Option<String>], results: &mut [Value]) {
        // First capture any global or root object so injected folders inherit user settings.
        for (scope, value) in scope_uris.iter().zip(results.iter()) {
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

        for (scope, value) in scope_uris.iter().zip(results.iter_mut()) {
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
                if let Some(sourcemap) = sourcemap.as_object_mut() {
                    self.configure_sourcemap(project, sourcemap);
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

pub fn run_proxy(config: &EviConfig, config_path: Option<&Path>, args: &[String]) -> Result<()> {
    let exe = std::env::current_exe().context("failed to resolve current evi executable")?;
    let mut server_args = Vec::new();
    if !has_flag(args, "--definitions") {
        if let Ok(defs_path) = materialize_roblox_definitions() {
            server_args.push(format!("--definitions={}", defs_path.display()));
        }
    }
    server_args.extend_from_slice(args);

    // Deleted with the sourcemaps in it when the editor is done.
    let work_dir = crate::testing::WorkDir(crate::rustudio::scratch_dir()?);
    let sourcemaps = Sourcemaps::new(exe.clone(), work_dir.0.clone());
    let mut state = ProxyState::new(config, config_path, sourcemaps);
    if !has_flag(args, "--base-luaurc") {
        state.picks_luaurc = true;
        state.luaurc = workspace_luaurc(config, true)?;
    }

    let command = ServerCommand {
        exe,
        args: server_args,
    };
    let (events, incoming) = mpsc::channel();
    spawn_reader(
        io::stdin(),
        events.clone(),
        Event::FromClient,
        Event::ClientClosed,
    );
    let mut proxy = Proxy {
        server: Server::start(&command, state.luaurc_path(), 0, &events)?,
        state,
        command,
        to_client: BufWriter::new(io::stdout()),
        events,
        next_id: 1,
        initialized: false,
        shutting_down: false,
        catching_up: None,
        watchers: Vec::new(),
        registrations: Vec::new(),
        progress: HashSet::new(),
        studio_plugin: None,
    };
    let result = proxy.run(&incoming);
    proxy.server.close();
    result
}

/// Sits between the editor and luau-lsp.
struct Proxy<W: Write> {
    state: ProxyState,
    command: ServerCommand,
    server: Server,
    to_client: W,
    events: mpsc::Sender<Event>,
    /// The ID of the next request to the editor.
    next_id: u64,
    initialized: bool,
    shutting_down: bool,
    /// What to do once the sourcemaps that are being made are ready.
    catching_up: Option<CatchUp>,
    /// What evi has asked the editor to watch.
    watchers: Vec<Value>,
    /// What luau-lsp has registered with the editor.
    registrations: Vec<Value>,
    /// What luau-lsp shows progress on.
    progress: HashSet<Value>,
    /// The last thing that the Studio plugin told luau-lsp.
    studio_plugin: Option<Value>,
}

impl<W: Write> Proxy<W> {
    fn run(&mut self, incoming: &mpsc::Receiver<Event>) -> Result<()> {
        loop {
            let ready = self.initialized && !self.shutting_down && self.catching_up.is_none();
            let deadline = self.state.pending.deadline().filter(|_| ready);
            let event = match deadline.map(|at| at.saturating_duration_since(Instant::now())) {
                Some(wait) if wait.is_zero() => {
                    self.catch_up()?;
                    continue;
                }
                Some(wait) => match incoming.recv_timeout(wait) {
                    Ok(event) => event,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return Ok(()),
                },
                None => match incoming.recv() {
                    Ok(event) => event,
                    Err(_) => return Ok(()),
                },
            };
            match event {
                Event::ClientClosed => return Ok(()),
                Event::FromClient(msg) => {
                    if self.from_client(msg)?.is_break() {
                        return Ok(());
                    }
                }
                Event::SourcemapsUpdated => {
                    if let Some(how) = self.catching_up.take() {
                        self.tell_server(how)?;
                    }
                }
                // A server that was replaced may still have had something to say.
                Event::FromServer(generation, _) | Event::ServerClosed(generation)
                    if generation != self.server.generation => {}
                Event::ServerClosed(_) => return Ok(()),
                Event::FromServer(_, msg) => self.from_server(msg)?,
            }
        }
    }

    fn send_client(&mut self, msg: &Value) -> Result<()> {
        write_message(&mut self.to_client, msg)
    }

    /// Ask the editor for something that needs no answer.
    fn request_client(&mut self, method: &str, params: Value) -> Result<()> {
        let id = self.next_id;
        self.next_id += 1;
        let mut msg = json!({ "jsonrpc": "2.0", "id": id, "method": method });
        if !params.is_null() {
            msg["params"] = params;
        }
        self.send_client(&msg)
    }

    fn from_client(&mut self, mut msg: Value) -> Result<ControlFlow<()>> {
        let Some(method) = msg["method"].as_str().map(str::to_string) else {
            self.answer_server(msg)?;
            return Ok(ControlFlow::Continue(()));
        };
        let state = &mut self.state;
        let uri = msg["params"]["textDocument"]["uri"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        let mut post_to_client = None;

        match method.as_str() {
            "textDocument/formatting" | "textDocument/rangeFormatting" if state.stylua_enabled => {
                let is_range = method == "textDocument/rangeFormatting";
                if let Some(response) = state.handle_formatting_request(&msg, is_range) {
                    self.send_client(&response)?;
                }
                return Ok(ControlFlow::Continue(()));
            }
            "initialize" => {
                state.client = ClientSupport::new(&msg["params"]["capabilities"]);
                state.initialize = Some(msg.clone());
                state.prepare_initialize(&mut msg);
            }
            "textDocument/didOpen" => {
                let document = &msg["params"]["textDocument"];
                if let Some(text) = document["text"].as_str() {
                    let document = Document {
                        language_id: document["languageId"]
                            .as_str()
                            .unwrap_or("luau")
                            .to_string(),
                        version: document["version"].as_i64().unwrap_or_default(),
                        text: text.to_string(),
                    };
                    state.documents.open(uri.clone(), document);
                    post_to_client = state.lint_document_and_build_notification(&uri);
                }
            }
            "textDocument/didChange" => {
                let changes = msg["params"]["contentChanges"].as_array();
                for change in changes.into_iter().flatten() {
                    let Some(text) = change["text"].as_str() else {
                        continue;
                    };
                    let range = serde_json::from_value::<Range>(change["range"].clone()).ok();
                    state
                        .documents
                        .apply_change(&uri, range, text, state.position_encoding);
                }
                if let Some(version) = msg["params"]["textDocument"]["version"].as_i64() {
                    state.documents.set_version(&uri, version);
                }
                post_to_client = state.lint_document_and_build_notification(&uri);
            }
            "textDocument/didSave" => {
                // Not every editor reports changes on disk.
                if file_uri_to_path(&uri).is_some_and(|path| is_project_file(&path)) {
                    state.note_change(&uri, false);
                }
                post_to_client = state.lint_document_and_build_notification(&uri);
            }
            "textDocument/didClose" => {
                state.documents.close(&uri);
                if state.selene_diags.remove(&uri).is_some() {
                    post_to_client = Some(state.build_merged_diagnostics(&uri, None));
                }
            }
            "workspace/didChangeWatchedFiles" => {
                let changes = msg["params"]["changes"].as_array();
                for change in changes.into_iter().flatten() {
                    if let Some(uri) = change["uri"].as_str() {
                        state.note_change(uri, change["type"] != 2);
                    }
                }
            }
            "workspace/didChangeWorkspaceFolders" => {
                // A new server also finds the projects in them.
                state.change_folders(&msg["params"]["event"]);
                return Ok(ControlFlow::Continue(()));
            }
            "$/setTrace" => {
                if let Some(initialize) = &mut state.initialize {
                    initialize["params"]["trace"] = msg["params"]["value"].clone();
                }
            }
            "$/plugin/full" => self.studio_plugin = Some(msg.clone()),
            "$/plugin/clear" => self.studio_plugin = None,
            "shutdown" => self.shutting_down = true,
            _ => {}
        }

        if let Some(id) = msg.get("id") {
            self.state
                .client_requests
                .insert(id.clone(), method.clone());
        }
        self.server.send(&msg)?;
        if let Some(msg) = post_to_client {
            self.send_client(&msg)?;
        }
        match method.as_str() {
            "initialized" => {
                self.initialized = true;
                self.watch_files()?;
            }
            "exit" => return Ok(ControlFlow::Break(())),
            _ => {}
        }
        Ok(ControlFlow::Continue(()))
    }

    /// Pass on the editor's answer to a request of the server.
    fn answer_server(&mut self, mut msg: Value) -> Result<()> {
        // Others are from evi, or from a server that is gone.
        let Some(request) = msg["id"]
            .as_u64()
            .and_then(|id| self.state.server_requests.remove(&id))
        else {
            return Ok(());
        };
        msg["id"] = request.id;
        if let (Some(scopes), Some(results)) = (
            request.config_scopes,
            msg.get_mut("result").and_then(Value::as_array_mut),
        ) {
            self.state.rewrite_config_response(&scopes, results);
        }
        self.server.send(&msg)
    }

    fn from_server(&mut self, mut msg: Value) -> Result<()> {
        let Some(method) = msg["method"].as_str().map(str::to_string) else {
            if msg["id"] == REPLAY_ID {
                return Ok(());
            }
            let answered = self.state.client_requests.remove(&msg["id"]);
            if answered.as_deref() == Some("initialize") {
                self.state.handle_initialize_response(&mut msg);
            }
            return self.send_client(&msg);
        };

        match method.as_str() {
            "textDocument/publishDiagnostics" => {
                let params = &msg["params"];
                if let (Some(uri), Some(diags)) =
                    (params["uri"].as_str(), params["diagnostics"].as_array())
                {
                    self.state
                        .luau_push_diags
                        .insert(uri.to_string(), diags.clone());
                    msg = self
                        .state
                        .build_merged_diagnostics(uri, params.get("version"));
                }
            }
            "$/progress" => {
                let token = &msg["params"]["token"];
                match msg["params"]["value"]["kind"].as_str() {
                    Some("begin") => drop(self.progress.insert(token.clone())),
                    Some("end") => drop(self.progress.remove(token)),
                    _ => {}
                }
            }
            "client/registerCapability" | "client/unregisterCapability" => {
                if !self.track_registrations(&method, &mut msg["params"]) {
                    return self
                        .server
                        .send(&json!({ "jsonrpc": "2.0", "id": msg["id"], "result": null }));
                }
            }
            _ => {}
        }

        if let Some(id) = msg.get("id").cloned() {
            let config_scopes = (method == "workspace/configuration").then(|| {
                let items = msg["params"]["items"].as_array();
                items
                    .into_iter()
                    .flatten()
                    .map(|item| item["scopeUri"].as_str().map(normalize_uri))
                    .collect::<Vec<_>>()
            });
            if let Some(scopes) = &config_scopes {
                if !self.state.client.configuration {
                    let mut results = vec![Value::Null; scopes.len()];
                    self.state.rewrite_config_response(scopes, &mut results);
                    return self
                        .server
                        .send(&json!({ "jsonrpc": "2.0", "id": id, "result": results }));
                }
            }
            msg["id"] = json!(self.next_id);
            self.state
                .server_requests
                .insert(self.next_id, ServerRequest { id, config_scopes });
            self.next_id += 1;
        }
        self.send_client(&msg)
    }

    /// Leave out what the editor doesn't need to hear: a new server registers the same
    /// things again, and evi itself keeps track of the temporary sourcemaps. Returns
    /// whether there is anything left.
    fn track_registrations(&mut self, method: &str, params: &mut Value) -> bool {
        if method == "client/registerCapability" {
            let Some(added) = params["registrations"].as_array_mut() else {
                return true;
            };
            added.retain(|registration| {
                let is_new = !self.registrations.contains(registration)
                    && !(self.state.rojo_enabled && registration["id"] == "sourcemapWatching");
                if is_new {
                    self.registrations.push(registration.clone());
                }
                is_new
            });
            !added.is_empty()
        } else {
            // The protocol has this typo.
            let Some(removed) = params["unregisterations"].as_array_mut() else {
                return true;
            };
            removed.retain(|removed| {
                let before = self.registrations.len();
                self.registrations
                    .retain(|registration| registration["id"] != removed["id"]);
                self.registrations.len() < before
            });
            !removed.is_empty()
        }
    }

    /// Ask the editor to report changes to the files that evi cares about.
    fn watch_files(&mut self) -> Result<()> {
        const METHOD: &str = "workspace/didChangeWatchedFiles";
        if !self.state.client.watched_files {
            return Ok(());
        }
        let watchers = changes::watchers(
            self.state.projects_by_uri.values(),
            self.state.client.relative_patterns,
        );
        if watchers == self.watchers {
            return Ok(());
        }
        let is_first = self.watchers.is_empty();
        self.watchers = watchers;
        if !is_first {
            let removed = json!([{ "id": "evi-files", "method": METHOD }]);
            self.request_client(
                "client/unregisterCapability",
                json!({ "unregisterations": removed }),
            )?;
        }
        let added = json!([{
            "id": "evi-files",
            "method": METHOD,
            "registerOptions": { "watchers": self.watchers },
        }]);
        self.request_client(
            "client/registerCapability",
            json!({ "registrations": added }),
        )
    }

    /// Act on the changes since the last time.
    fn catch_up(&mut self) -> Result<()> {
        let changes = std::mem::take(&mut self.state.pending);
        let mut how = CatchUp::Refresh;
        if changes.settings || !changes.projects.is_empty() {
            how = CatchUp::Reload;
            // New files can mean new aliases.
            if self.state.reload_settings() {
                how = CatchUp::Restart;
            }
            self.watch_files()?;
        }
        if changes.restart {
            how = CatchUp::Restart;
        }
        if changes.settings {
            self.lint_open_documents()?;
        }

        let outdated: Vec<_> = changes
            .projects
            .iter()
            .filter(|_| self.state.rojo_enabled)
            .filter_map(|uri| self.state.projects_by_uri.get(uri).cloned())
            .collect();
        if outdated.is_empty() {
            return self.tell_server(how);
        }
        self.catching_up = Some(how);
        let sourcemaps = self.state.sourcemaps.clone();
        let events = self.events.clone();
        thread::spawn(move || {
            sourcemaps.update(&outdated);
            let _ = events.send(Event::SourcemapsUpdated);
        });
        Ok(())
    }

    fn lint_open_documents(&mut self) -> Result<()> {
        let uris: Vec<String> = self
            .state
            .documents
            .iter()
            .map(|(uri, _)| uri.to_string())
            .collect();
        for uri in uris {
            let msg = if self.state.selene_enabled {
                self.state.lint_document_and_build_notification(&uri)
            } else {
                let had_any = self.state.selene_diags.remove(&uri).is_some();
                had_any.then(|| self.state.build_merged_diagnostics(&uri, None))
            };
            if let Some(msg) = msg {
                self.send_client(&msg)?;
            }
        }
        Ok(())
    }

    fn tell_server(&mut self, how: CatchUp) -> Result<()> {
        if self.shutting_down {
            return Ok(());
        }
        match how {
            CatchUp::Restart => self.restart_server(),
            // luau-lsp marks changed files as such, but doesn't tell the editor. It is
            // ahead of the editor's next questions, as it takes messages in order.
            CatchUp::Refresh if self.state.client.pull_diagnostics => {
                if self.state.client.refresh.contains(&DIAGNOSTIC_REFRESH) {
                    self.request_client(DIAGNOSTIC_REFRESH, Value::Null)?;
                }
                Ok(())
            }
            // It ignores changes to files outside of its folders, such as the temporary
            // sourcemaps. With its configuration, it reads those again too.
            CatchUp::Refresh | CatchUp::Reload => self.server.send(&json!({
                "jsonrpc": "2.0",
                "method": "workspace/didChangeConfiguration",
                "params": { "settings": null },
            })),
        }
    }

    /// Put a new server in place of the running one, without the editor noticing.
    fn restart_server(&mut self) -> Result<()> {
        let Some(mut initialize) = self.state.initialize.clone() else {
            return Ok(());
        };
        tracing::debug!("starting a new luau-lsp for the changed settings");
        let generation = self.server.generation + 1;
        let new = Server::start(
            &self.command,
            self.state.luaurc_path(),
            generation,
            &self.events,
        )?;
        std::mem::replace(&mut self.server, new).kill();

        // Nobody will answer these anymore.
        self.state.server_requests.clear();
        for (id, method) in std::mem::take(&mut self.state.client_requests) {
            let error = if method.ends_with("/diagnostic") {
                json!({
                    "code": -32802, // ServerCancelled
                    "message": "the language server restarted",
                    "data": { "retriggerRequest": true },
                })
            } else {
                json!({
                    "code": -32801, // ContentModified
                    "message": "the language server restarted",
                })
            };
            self.send_client(&json!({ "jsonrpc": "2.0", "id": id, "error": error }))?;
        }
        for token in std::mem::take(&mut self.progress) {
            self.send_client(&json!({
                "jsonrpc": "2.0",
                "method": "$/progress",
                "params": { "token": token, "value": { "kind": "end" } },
            }))?;
        }

        initialize["id"] = json!(REPLAY_ID);
        self.state.prepare_initialize(&mut initialize);
        self.server.send(&initialize)?;
        self.server
            .send(&json!({ "jsonrpc": "2.0", "method": "initialized", "params": {} }))?;
        for (uri, document) in self.state.documents.iter() {
            self.server.send(&json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": { "textDocument": {
                    "uri": uri,
                    "languageId": document.language_id,
                    "version": document.version,
                    "text": document.text,
                } },
            }))?;
        }
        if let Some(plugin) = &self.studio_plugin {
            self.server.send(plugin)?;
        }
        self.watch_files()?;
        for method in self.state.client.refresh.clone() {
            self.request_client(method, Value::Null)?;
        }
        Ok(())
    }
}

/// The `.luaurc` that the language server starts from. It takes only one, so when
/// the working directory has several projects, the first one decides. A `.luaurc`
/// file in a project still goes on top.
fn workspace_luaurc(config: &EviConfig, warn: bool) -> Result<BaseLuaurc> {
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
        if warn && resolved_base_luaurc(&other.settings, other_root, &other.src_dirs)? != luaurc {
            tracing::warn!(
                used = %root.display(),
                ignored = %other_root.display(),
                "projects have different Luau settings in evi.toml, but the language server can only use one; a .luaurc file in the project still works"
            );
        }
    }
    Ok(luaurc.map(|path| {
        let contents = fs::read_to_string(&path).ok();
        (path, contents)
    }))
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

fn is_lua_file(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("lua" | "luau")
    )
}

fn is_project_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".project.json") || name.ends_with(".project.jsonc"))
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
