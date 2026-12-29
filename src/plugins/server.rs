//! Runs the server side of a plugin, as a Lune script on a thread of its own.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use librojo::{EviRequest, EviResponse};
use lune_std::LuneStandardGlobal;
use lune_utils::fmt::ErrorComponents;
use lune_utils::process::{ProcessArgs, ProcessEnv, ProcessJitEnablement};
use mlua::prelude::*;
use mlua_luau_scheduler::{Functions, Scheduler};
use tokio::sync::{mpsc as channel, oneshot, watch};

use super::routes::{self, Pattern};

const HOST: &str = include_str!("server.luau");
/// How long a plugin can take to start before evi goes on without waiting.
const START: Duration = Duration::from_secs(5);
const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

/// What a plugin's `server.luau` gets to know.
pub struct Settings {
    pub name: String,
    pub file: PathBuf,
    pub options: toml::Table,
    pub url: String,
}

struct Route {
    method: &'static str,
    pattern: Pattern,
}

struct Call {
    route: usize,
    params: BTreeMap<String, String>,
    request: EviRequest,
    reply: oneshot::Sender<EviResponse>,
}

/// A running plugin. It stops when this is dropped.
pub struct Server {
    name: String,
    routes: Arc<Mutex<Vec<Route>>>,
    calls: channel::UnboundedSender<Call>,
    /// Closes when the plugin has ended.
    ended: watch::Receiver<()>,
    stop: Arc<AtomicBool>,
    stopping: Option<oneshot::Sender<()>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(stopping) = self.stopping.take() {
            let _ = stopping.send(());
        }
    }
}

/// What a plugin makes of a request.
pub enum Answer {
    Pending(Pin<Box<dyn Future<Output = EviResponse> + Send>>),
    /// It has the path, but not with this method.
    WrongMethod,
    NotMine,
}

impl Server {
    /// Start a plugin, and wait until it has set up its routes.
    pub fn start(settings: Settings) -> Self {
        let name = settings.name.clone();
        let routes = Arc::new(Mutex::new(Vec::new()));
        let (calls, incoming) = channel::unbounded_channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (stopping, stopped) = oneshot::channel();
        let (ready, is_ready) = mpsc::channel();
        let (end, ended) = watch::channel(());

        let host = Host {
            settings,
            routes: Arc::clone(&routes),
            stop: Arc::clone(&stop),
        };
        thread::spawn(move || {
            let name = host.settings.name.clone();
            if let Err(err) = host.run(incoming, stopped, ready.clone()) {
                tracing::error!("plugin {name} can't run: {err}");
            }
            // Lune's libraries keep the script's memory alive, and with it all that
            // it holds. So whoever waits for the plugin has to hear it from here.
            drop(end);
            let _ = ready.send(());
        });
        if is_ready.recv_timeout(START).is_err() {
            tracing::warn!("plugin {name} is still starting");
        }
        Self {
            name,
            routes,
            calls,
            ended,
            stop,
            stopping: Some(stopping),
        }
    }

    pub fn answer(&self, request: &EviRequest) -> Answer {
        let routes = self.routes.lock().unwrap_or_else(|err| err.into_inner());
        let mut has_path = false;
        for (index, route) in routes.iter().enumerate() {
            let Some(params) = route.pattern.matches(&request.path) else {
                continue;
            };
            has_path = true;
            if route.method != request.method {
                continue;
            }
            let (reply, answer) = oneshot::channel();
            // If the plugin is gone, waiting for it ends at once.
            let _ = self.calls.send(Call {
                route: index,
                params,
                request: request.clone(),
                reply,
            });
            let (name, mut ended) = (self.name.clone(), self.ended.clone());
            return Answer::Pending(Box::pin(async move {
                tokio::select! {
                    biased;
                    Ok(response) = answer => response,
                    _ = ended.changed() => plain(503, format!("plugin {name} isn't running")),
                }
            }));
        }
        match has_path {
            true => Answer::WrongMethod,
            false => Answer::NotMine,
        }
    }
}

/// Everything on the plugin's own thread.
struct Host {
    settings: Settings,
    routes: Arc<Mutex<Vec<Route>>>,
    stop: Arc<AtomicBool>,
}

impl Host {
    fn run(
        self,
        calls: channel::UnboundedReceiver<Call>,
        stopped: oneshot::Receiver<()>,
        ready: mpsc::Sender<()>,
    ) -> Result<()> {
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let name = self.settings.name.clone();
        let lua = Lua::new();
        // Gets even an endless loop to stop.
        let stop = Arc::clone(&self.stop);
        lua.set_interrupt(move |_| match stop.load(Ordering::Relaxed) {
            true => Err(LuaError::runtime("the plugin has to stop")),
            false => Ok(LuaVmState::Continue),
        });
        let stop = Arc::clone(&self.stop);
        let scheduler = Scheduler::new(lua.clone());
        self.set_up(&lua, calls, ready)?;
        scheduler.set_error_callback(move |err| {
            if !stop.load(Ordering::Relaxed) {
                let err = ErrorComponents::from(err).to_string();
                tracing::error!("plugin {name}: {}", err.trim_end());
            }
        });
        scheduler.push_thread_back(lua.load(HOST).set_name("=evi"), ())?;
        executor.block_on(async {
            tokio::select! {
                // Dropping all of this ends whatever the plugin still does.
                _ = stopped => {}
                () = scheduler.run() => {
                    tracing::warn!("plugin {} isn't running anymore", self.settings.name);
                }
            }
        });
        Ok(())
    }

    /// Get Lune's libraries and those of evi ready, the way that Lune does.
    fn set_up(
        &self,
        lua: &Lua,
        calls: channel::UnboundedReceiver<Call>,
        ready: mpsc::Sender<()>,
    ) -> LuaResult<()> {
        let threads = Functions::new(lua.clone())?;
        let coroutine = lua.globals().get::<LuaTable>("coroutine")?;
        coroutine.set("resume", threads.resume)?;
        coroutine.set("wrap", threads.wrap)?;

        // Not _VERSION, since Lune only knows the version of a Luau that it built.
        let globals = LuneStandardGlobal::ALL.iter();
        for global in globals.filter(|global| **global != LuneStandardGlobal::Version) {
            lua.globals()
                .set(global.name(), global.create(lua.clone())?)?;
        }
        lua.sandbox(true)?;
        // The sandbox makes the first one read-only.
        let shared = LuneStandardGlobal::GTable;
        lua.globals()
            .set(shared.name(), shared.create(lua.clone())?)?;

        lua.set_app_data(ProcessArgs::from_iter(Vec::<OsString>::new()));
        lua.set_app_data(ProcessEnv::current());
        lua.set_app_data(ProcessJitEnablement::default());
        lune_std::inject_std(lua.clone())?;
        lua.register_module("@evi/host", self.library(lua, calls, ready)?)
    }

    /// What `server.luau` in this folder works with.
    fn library(
        &self,
        lua: &Lua,
        calls: channel::UnboundedReceiver<Call>,
        ready: mpsc::Sender<()>,
    ) -> LuaResult<LuaTable> {
        let library = lua.create_table()?;
        let handlers = lua.create_table()?;

        let file = self.settings.file.clone();
        library.set(
            "load",
            lua.create_function(move |lua, ()| load(lua, &file).into_lua_err())?,
        )?;
        library.set(
            "ready",
            lua.create_function(move |_, ()| {
                let _ = ready.send(());
                Ok(())
            })?,
        )?;
        let name = self.settings.name.clone();
        library.set(
            "fail",
            lua.create_function(move |_, err: String| {
                tracing::error!("plugin {name}: {}", own_trace(&err));
                Ok(())
            })?,
        )?;
        library.set("server", self.server(lua, &handlers)?)?;

        let calls = Arc::new(tokio::sync::Mutex::new(calls));
        let name = self.settings.name.clone();
        library.set(
            "next",
            lua.create_async_function(move |lua, ()| {
                let calls = Arc::clone(&calls);
                let handlers = handlers.clone();
                let name = name.clone();
                async move {
                    let Some(call) = calls.lock().await.recv().await else {
                        // evi is about to drop the runtime.
                        return std::future::pending().await;
                    };
                    let handler: LuaFunction = handlers.get(call.route + 1)?;
                    let request = request_table(&lua, &call)?;
                    Ok((handler, request, reply(&lua, name, call)?))
                }
            })?,
        )?;
        Ok(library)
    }

    /// The `server` that the plugin gets.
    fn server(&self, lua: &Lua, handlers: &LuaTable) -> LuaResult<LuaTable> {
        let server = lua.create_table()?;
        server.set("name", self.settings.name.as_str())?;
        server.set("url", self.settings.url.as_str())?;
        server.set("options", lua.to_value(&self.settings.options)?)?;
        for method in METHODS {
            let routes = Arc::clone(&self.routes);
            let handlers = handlers.clone();
            let add = move |_: &Lua, (path, handler): (String, LuaFunction)| {
                let pattern = Pattern::parse(&path).into_lua_err()?;
                let mut routes = routes.lock().unwrap_or_else(|err| err.into_inner());
                handlers.raw_push(handler)?;
                routes.push(Route { method, pattern });
                Ok(())
            };
            server.set(method.to_ascii_lowercase(), lua.create_function(add)?)?;
        }
        Ok(server)
    }
}

/// The plugin's module, named so that it can require its neighbors.
fn load(lua: &Lua, file: &Path) -> Result<LuaFunction> {
    let source = fs::read(file).with_context(|| format!("failed to read {}", file.display()))?;
    let mut module = file.with_extension("");
    if module.file_name().is_some_and(|name| name == "init") {
        module.pop();
    }
    let name = module.display().to_string().replace('\\', "/");
    let chunk = lua.load(source).set_name(format!("@{name}"));
    Ok(chunk.into_function()?)
}

fn request_table(lua: &Lua, call: &Call) -> LuaResult<LuaTable> {
    let request = &call.request;
    let table = lua.create_table()?;
    table.set("method", request.method.as_str())?;
    table.set("path", request.path.as_str())?;
    table.set("params", call.params.clone())?;
    table.set("query", routes::query(request.query.as_deref()))?;
    let headers: BTreeMap<&str, &str> = request
        .headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .collect();
    table.set("headers", headers)?;
    table.set("body", lua.create_string(&request.body)?)?;
    Ok(table)
}

/// A function that sends what the handler returned, or its error.
fn reply(lua: &Lua, name: String, call: Call) -> LuaResult<LuaFunction> {
    let Call { request, reply, .. } = call;
    let reply = Mutex::new(Some(reply));
    lua.create_function(move |_, (ok, result): (bool, LuaValue)| {
        let response = match ok {
            true => response(&result),
            false => Err(anyhow::anyhow!("{}", own_trace(&result.to_string()?))),
        };
        let response = response.unwrap_or_else(|err| {
            let what = format!("{} {}", request.method, request.path);
            tracing::error!("plugin {name} failed at {what}: {err:#}");
            plain(500, format!("plugin {name} failed: {err:#}"))
        });
        let reply = reply.lock().unwrap_or_else(|err| err.into_inner()).take();
        if let Some(reply) = reply {
            // Whoever asked may have given up.
            let _ = reply.send(response);
        }
        Ok(())
    })
}

/// An error and where it came from, in the plugin's own files.
fn own_trace(err: &str) -> String {
    let mut lines: Vec<&str> = Vec::new();
    for line in err.lines() {
        let place = line.trim_start();
        let is_ours = place.starts_with("evi:") || place.starts_with("[C]");
        if !is_ours && !place.is_empty() && place != "stack traceback:" {
            lines.push(line);
        }
    }
    lines.join("\n")
}

pub fn plain(status: u16, text: impl Into<String>) -> EviResponse {
    EviResponse {
        status,
        headers: vec![content_type("text/plain; charset=utf-8")],
        body: text.into().into_bytes(),
    }
}

fn content_type(value: &str) -> (String, String) {
    ("content-type".to_string(), value.to_string())
}

fn response(value: &LuaValue) -> Result<EviResponse> {
    let LuaValue::Table(table) = value else {
        let (body, kind) = body(value)?;
        return Ok(EviResponse {
            status: if kind.is_some() { 200 } else { 204 },
            headers: kind.map(content_type).into_iter().collect(),
            body,
        });
    };
    const FIELDS: [&str; 3] = ["status", "headers", "body"];
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (key, _) = pair?;
        let known = key.as_string().and_then(|key| key.to_str().ok());
        if !known.is_some_and(|key| FIELDS.contains(&&*key)) {
            // Most likely data that was meant to be the body.
            anyhow::bail!(
                "a response can only have `status`, `headers` and `body`, not `{}`. \
                 Use serde.encode(\"json\", value) to answer with a table",
                key.to_string()?
            );
        }
    }

    let (body, kind) = body(&table.get("body")?)?;
    let status = table
        .get::<Option<u16>>("status")?
        .unwrap_or(if kind.is_some() { 200 } else { 204 });
    let mut headers: Vec<(String, String)> = table
        .get::<Option<BTreeMap<String, String>>>("headers")?
        .unwrap_or_default()
        .into_iter()
        .collect();
    let has_type = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("content-type"));
    if let (false, Some(kind)) = (has_type, kind) {
        headers.push(content_type(kind));
    }
    Ok(EviResponse {
        status,
        headers,
        body,
    })
}

/// The bytes of a body and what they are, unless there are none.
fn body(value: &LuaValue) -> Result<(Vec<u8>, Option<&'static str>)> {
    Ok(match value {
        LuaValue::Nil => (Vec::new(), None),
        LuaValue::String(text) => (text.as_bytes().to_vec(), Some("text/plain; charset=utf-8")),
        LuaValue::Buffer(buffer) => (buffer.to_vec(), Some("application/octet-stream")),
        other => anyhow::bail!(
            "a handler has to return a string, a buffer, a response or nothing, but this is: {}",
            other.type_name()
        ),
    })
}
