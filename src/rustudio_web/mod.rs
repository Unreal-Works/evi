//! Rustudio web on the dev server, with the project's place open in it. Experimental,
//! and off unless evi.toml has `rustudio.experimental_web`.
//!
//! Rustudio is used as it is. What evi needs from it, page.js does in the browser.

mod plugin;
mod release;
mod studio_plugins;

use std::fs;
use std::io::Write;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use librojo::{EviRequest, EviResponse, EviRouter};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::json;

use crate::launch::LaunchTicket;
use crate::studio;
use studio_plugins::{Source, StudioPlugin};

const ROOT: &str = "/rustudio/";
/// The place and the plugins, which only page.js may ask for.
const PRIVATE: &str = "evi/";
const SCRIPT: &str = include_str!("page.js");
/// Where the page of Rustudio web gets page.js, after its own scripts.
const BODY: &str = "<body>";

/// What `evi dev` knows about the place.
pub struct Settings {
    pub place: PathBuf,
    /// Makes the place when there is none yet.
    pub ensure_place: Box<dyn Fn() -> Result<()> + Send + Sync>,
    pub launch: Option<Arc<LaunchTicket>>,
    pub host: IpAddr,
    pub port: u16,
    pub studio_plugins: bool,
}

/// Rustudio web for one `evi dev`.
pub struct RustudioWeb {
    settings: Settings,
    files: PathBuf,
}

impl RustudioWeb {
    /// Get everything ready, which includes a download the first time.
    pub async fn new(settings: Settings) -> Result<Self> {
        // Everyone in the network could get the place and the plugins otherwise.
        if !settings.host.is_loopback() {
            bail!(
                "Rustudio web only works when bridge.listen_host is this computer, not {}",
                settings.host
            );
        }
        let files = release::get().await.context(
            "failed to get Rustudio web, turn off rustudio.experimental_web to go on without it",
        )?;
        Ok(Self { settings, files })
    }

    /// The address of the page. Rustudio doesn't let plugins make requests to the host
    /// that it is on, and evi's plugin uses `localhost`, so this has to be another one.
    pub fn url(&self) -> String {
        let host = match self.settings.host {
            IpAddr::V4(host) => host.to_string(),
            IpAddr::V6(host) => format!("[{host}]"),
        };
        format!("http://{host}:{}{ROOT}", self.settings.port)
    }

    /// Answers requests for Rustudio web, and leaves the others to `next`.
    pub fn router(self: Arc<Self>, next: Option<EviRouter>) -> EviRouter {
        Arc::new(move |request| {
            if request.path != ROOT.trim_end_matches('/') && !request.path.starts_with(ROOT) {
                return next.as_ref()?(request);
            }
            let web = Arc::clone(&self);
            Some(Box::pin(async move {
                tokio::task::spawn_blocking(move || web.answer(&request))
                    .await
                    .unwrap_or_else(|err| text(500, err.to_string()))
            }))
        })
    }

    fn answer(&self, request: &EviRequest) -> EviResponse {
        let header = |name: &str| {
            let mut headers = request.headers.iter();
            headers.find(|(key, _)| key == name).map(|(_, value)| value)
        };
        let path = request.path.strip_prefix(ROOT);
        let is_page = path.is_none_or(str::is_empty);
        let on_own_host =
            header("host").is_some_and(|host| self.url() == format!("http://{host}{ROOT}"));
        if is_page && (path.is_none() || !on_own_host) {
            return EviResponse {
                status: 302,
                headers: vec![("location".to_string(), self.url())],
                body: Vec::new(),
            };
        }

        let path = path.unwrap_or_default();
        let answer = match (request.method.as_str(), path.strip_prefix(PRIVATE)) {
            ("GET", None) if is_page => self.page(),
            ("GET", None) => {
                let accepted = header("accept-encoding").map_or("", String::as_str);
                Ok(self.file(path, accepted))
            }
            // Browsers send this for every request that a page makes.
            (_, Some(_)) if header("sec-fetch-site").is_none_or(|site| site != "same-origin") => {
                Ok(text(403, "only Rustudio web can use this"))
            }
            ("GET", Some("place")) => self.stamped_place().map(binary),
            ("PUT", Some("place")) => self.save(&request.body).map(|()| text(200, "")),
            ("GET", Some(path)) => match path.strip_prefix("plugin/") {
                Some(path) => self.plugin(path),
                None => Ok(text(404, "not found")),
            },
            _ => Ok(text(405, "wrong method")),
        };
        answer.unwrap_or_else(|err| {
            tracing::error!("Rustudio web: {err:#}");
            text(500, format!("{err:#}"))
        })
    }

    /// Rustudio's own page, with page.js in it.
    fn page(&self) -> Result<EviResponse> {
        let file = self.files.join("index.html");
        let page = fs::read_to_string(&file)
            .with_context(|| format!("failed to read {}", file.display()))?;
        let mut plugins = vec![json!({
            "url": "evi/plugin/evi",
            "path": "/web-plugins/Plugins/evi.rbxm",
            "name": "evi",
        })];
        plugins.extend(self.studio_plugins().iter().map(describe));
        let session = json!({
            "version": release::VERSION,
            "place": self.place_name(),
            "plugins": plugins,
        });
        // The text could end the script element otherwise.
        let session = session.to_string().replace('<', "\\u003c");
        let addition = format!(
            "{BODY}\n<script id=\"evi-session\" type=\"application/json\">{session}</script>\n\
             <script>\n{SCRIPT}</script>\n"
        );
        let page = with_addition(&page, &addition)
            .with_context(|| format!("{} isn't what evi expects", file.display()))?;
        Ok(EviResponse {
            status: 200,
            headers: vec![
                header("content-type", "text/html; charset=utf-8"),
                header("cache-control", "no-store"),
                // Other sites can't put it in a frame and have you click there.
                header("content-security-policy", "frame-ancestors 'none'"),
            ],
            body: page.into_bytes(),
        })
    }

    /// One of the files that came with Rustudio web.
    fn file(&self, name: &str, accepted: &str) -> EviResponse {
        let is_plain = |c: char| c.is_ascii_alphanumeric() || "-_.".contains(c);
        if name.starts_with('.') || !name.chars().all(is_plain) {
            return text(404, "not found");
        }
        let accepts = |encoding: &str| {
            let mut names = accepted.split(',').map(|part| part.split(';').next());
            names.any(|name| name.is_some_and(|name| name.trim() == encoding))
        };
        let encodings = [("br", ".br"), ("gzip", ".gz")]
            .into_iter()
            .filter(|(encoding, _)| accepts(encoding));
        for (encoding, extension) in encodings.map(Some).chain([None]).map(Option::unzip) {
            let extension: &str = extension.unwrap_or_default();
            let Ok(body) = fs::read(self.files.join(format!("{name}{extension}"))) else {
                continue;
            };
            let mut headers = vec![
                header("content-type", content_type(name)),
                header("vary", "accept-encoding"),
                // Their names change with what is in them.
                header("cache-control", "max-age=86400"),
            ];
            headers.extend(encoding.map(|encoding: &str| header("content-encoding", encoding)));
            return EviResponse {
                status: 200,
                headers,
                body,
            };
        }
        text(404, "not found")
    }

    fn place_name(&self) -> String {
        let name = self.settings.place.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    }

    /// The place, with what evi's plugin needs to connect by itself. The file stays the
    /// way it is.
    fn stamped_place(&self) -> Result<Vec<u8>> {
        (self.settings.ensure_place)().context("failed to build the place")?;
        let read = |path: &Path| {
            fs::read(path).with_context(|| format!("failed to read {}", path.display()))
        };
        let place = read(&self.settings.place)?;
        let Some(launch) = &self.settings.launch else {
            return Ok(place);
        };
        let folder = tempfile::tempdir()?;
        let copy = folder.path().join(self.place_name());
        fs::write(&copy, &place)?;
        // The page is a new Studio each time that it loads, and only one can have a token.
        launch.rotate()?;
        launch.stamp_place(&copy, self.settings.host, self.settings.port)?;
        read(&copy)
    }

    fn save(&self, place: &[u8]) -> Result<()> {
        // Both .rbxl and .rbxlx start with this.
        if !place.starts_with(b"<roblox") {
            bail!("Rustudio didn't send a place");
        }
        let folder = match self.settings.place.parent() {
            Some(folder) if folder != Path::new("") => folder,
            _ => Path::new("."),
        };
        let mut file = tempfile::Builder::new()
            .prefix(".evi-")
            .tempfile_in(folder)?;
        file.write_all(place)?;
        // Temporary files are only for the user, places aren't.
        if let Ok(before) = fs::metadata(&self.settings.place) {
            fs::set_permissions(file.path(), before.permissions())?;
        }
        file.persist(&self.settings.place)
            .with_context(|| format!("failed to write {}", self.settings.place.display()))?;
        tracing::info!("saved {} from Rustudio web", self.settings.place.display());
        Ok(())
    }

    fn studio_plugins(&self) -> Vec<StudioPlugin> {
        if !self.settings.studio_plugins {
            return Vec::new();
        }
        let roblox = studio::roblox_dir();
        roblox
            .as_deref()
            .map(studio_plugins::find)
            .unwrap_or_default()
    }

    fn plugin(&self, path: &str) -> Result<EviResponse> {
        if path == "evi" {
            return plugin::contents().map(binary);
        }
        // Only what the page lists, so that this can't lead to other files.
        let mut plugins = self.studio_plugins().into_iter();
        match plugins.find(|plugin| route(&plugin.source) == path) {
            Some(plugin) => fs::read(&plugin.file)
                .map(binary)
                .with_context(|| format!("failed to read {}", plugin.file.display())),
            None => Ok(text(404, "it isn't there anymore")),
        }
    }
}

/// Put something in the page. Its own files are at the root, and evi has them elsewhere.
fn with_addition(page: &str, addition: &str) -> Option<String> {
    let files = [
        ("'/rustudio-", "'./rustudio-"),
        ("\"/rustudio-", "\"./rustudio-"),
    ];
    if !page.contains(BODY) || !files.iter().any(|(from, _)| page.contains(from)) {
        return None;
    }
    let page = files
        .iter()
        .fold(page.to_string(), |page, (from, to)| page.replace(from, to));
    Some(page.replacen(BODY, addition, 1))
}

fn route(source: &Source) -> String {
    match source {
        Source::Local(path) => {
            let encode = |part| utf8_percent_encode(part, NON_ALPHANUMERIC).to_string();
            format!("local/{}", encode(path.as_str()))
        }
        Source::Store { asset, version } => format!("store/{asset}/{version}"),
    }
}

/// What page.js needs to know about a plugin, such as where Rustudio looks for it.
fn describe(plugin: &StudioPlugin) -> serde_json::Value {
    let url = format!("{PRIVATE}plugin/{}", route(&plugin.source));
    match &plugin.source {
        Source::Local(path) => json!({
            "url": url,
            "path": format!("/web-plugins/Plugins/{path}"),
            "name": path,
        }),
        Source::Store { asset, version } => json!({
            "url": url,
            "path": format!("/web-plugins/0/InstalledPlugins/{asset}/{version}/Plugin.rbxm"),
            "name": format!("Plugin {asset}"),
            "asset": asset,
            "version": version,
        }),
    }
}

fn header(name: &str, value: &str) -> (String, String) {
    (name.to_string(), value.to_string())
}

fn text(status: u16, body: impl Into<String>) -> EviResponse {
    EviResponse {
        status,
        headers: vec![header("content-type", "text/plain; charset=utf-8")],
        body: body.into().into_bytes(),
    }
}

fn binary(body: Vec<u8>) -> EviResponse {
    EviResponse {
        status: 200,
        headers: vec![
            header("content-type", "application/octet-stream"),
            header("cache-control", "no-store"),
        ],
        body,
    }
}

fn content_type(name: &str) -> &'static str {
    match Path::new(name).extension().and_then(|ext| ext.to_str()) {
        Some("js") => "text/javascript; charset=utf-8",
        // Browsers only start with it while it downloads if it has this type.
        Some("wasm") => "application/wasm",
        Some("png") => "image/png",
        Some("webmanifest") => "application/manifest+json",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    const SAME_ORIGIN: (&str, &str) = ("sec-fetch-site", "same-origin");
    const PAGE: &str = "<html><head><link href=\"/rustudio-a.js\"></head><body>\n\
                        <script>import '/rustudio-a.js';</script></body></html>";

    fn settings(folder: &Path) -> Settings {
        let place = folder.join("build/my game.rbxl");
        let output = place.clone();
        Settings {
            place,
            ensure_place: Box::new(move || {
                if output.exists() {
                    return Ok(());
                }
                fs::create_dir_all(output.parent().expect("parent"))?;
                Ok(fs::write(&output, "<roblox!built")?)
            }),
            launch: None,
            host: IpAddr::V4(Ipv4Addr::LOCALHOST),
            port: 34872,
            studio_plugins: false,
        }
    }

    fn web(folder: &Path) -> RustudioWeb {
        let files = folder.join("web");
        fs::create_dir_all(&files).expect("folder");
        for (name, contents) in [
            ("index.html", PAGE),
            ("a.wasm.br", "br"),
            ("a.wasm.gz", "gz"),
            ("a.js", "plain"),
        ] {
            fs::write(files.join(name), contents).expect("file");
        }
        fs::write(folder.join("secret.js"), "secret").expect("file");
        let settings = settings(folder);
        RustudioWeb { settings, files }
    }

    fn send(
        web: &RustudioWeb,
        method: &str,
        path: &str,
        headers: &[(&str, &str)],
        body: &str,
    ) -> (u16, String) {
        let mut all = vec![header("host", "127.0.0.1:34872")];
        all.extend(headers.iter().map(|(name, value)| header(name, value)));
        let answer = web.answer(&EviRequest {
            method: method.to_string(),
            path: path.to_string(),
            query: None,
            headers: all,
            body: body.as_bytes().to_vec(),
        });
        let body = String::from_utf8_lossy(&answer.body).into_owned();
        (answer.status, body)
    }

    fn get(web: &RustudioWeb, path: &str, headers: &[(&str, &str)]) -> (u16, String) {
        send(web, "GET", path, headers, "")
    }

    #[test]
    fn page_gets_the_script_before_everything_else() {
        let root = tempfile::tempdir().expect("temp dir");
        let mut web = web(root.path());
        web.settings.place = root.path().join("<script>.rbxl");
        let (status, page) = get(&web, ROOT, &[]);
        assert_eq!(status, 200);
        assert!(page.contains("import './rustudio-a.js'"), "{page}");
        let (before, rest) = page.split_once("<body>").expect("body");
        assert!(before.contains("href=\"./rustudio-a.js\""), "{page}");
        let session = rest.split_once("application/json\">").expect("session").1;
        let session = session.split_once("</script>").expect("end").0;
        let session: serde_json::Value = serde_json::from_str(session).expect("json");
        assert_eq!(session["place"], "<script>.rbxl");
        assert_eq!(session["plugins"].as_array().expect("plugins").len(), 1);

        // Better than a page that doesn't do anything.
        fs::write(web.files.join("index.html"), "<html><body></body></html>").expect("page");
        let (status, message) = get(&web, ROOT, &[]);
        assert_eq!(status, 500);
        assert!(message.contains("isn't what evi expects"), "{message}");
    }

    #[test]
    fn page_moves_to_the_address_that_works() {
        let root = tempfile::tempdir().expect("temp dir");
        let web = web(root.path());
        assert_eq!(web.url(), "http://127.0.0.1:34872/rustudio/");
        for (path, host) in [
            ("/rustudio", "127.0.0.1:34872"),
            ("/rustudio/", "localhost:34872"),
        ] {
            let answer = web.answer(&EviRequest {
                method: "GET".to_string(),
                path: path.to_string(),
                query: None,
                headers: vec![header("host", host)],
                body: Vec::new(),
            });
            assert_eq!(answer.status, 302);
            assert_eq!(answer.headers, [header("location", &web.url())]);
        }
    }

    #[test]
    fn serves_only_its_own_files() {
        let root = tempfile::tempdir().expect("temp dir");
        let web = web(root.path());
        let get = |path: &str, encodings: &str| {
            get(
                &web,
                &format!("{ROOT}{path}"),
                &[("accept-encoding", encodings)],
            )
        };
        let ok = |body: &str| (200, body.to_string());
        assert_eq!(get("a.wasm", "gzip, deflate, br;q=1"), ok("br"));
        assert_eq!(get("a.wasm", "gzip"), ok("gz"));
        assert_eq!(get("a.wasm", "").0, 404);
        assert_eq!(get("a.js", "gzip, br"), ok("plain"));
        for path in [
            "../secret.js",
            "%2e%2e/secret.js",
            "..",
            ".",
            "..\\secret.js",
            "b.js",
        ] {
            assert_eq!(get(path, "br").0, 404, "{path}");
        }
        assert_eq!(send(&web, "POST", "/rustudio/a.js", &[], "").0, 405);
    }

    #[test]
    fn place_is_only_for_the_page() {
        let root = tempfile::tempdir().expect("temp dir");
        let web = web(root.path());
        let place = "/rustudio/evi/place";
        for headers in [&[][..], &[("sec-fetch-site", "none")]] {
            assert_eq!(get(&web, place, headers).0, 403);
            assert_eq!(get(&web, "/rustudio/evi/plugin/evi", headers).0, 403);
            assert_eq!(send(&web, "PUT", place, headers, "<roblox!").0, 403);
        }
        assert!(!web.settings.place.exists());

        let built = (200, "<roblox!built".to_string());
        assert_eq!(get(&web, place, &[SAME_ORIGIN]), built);
        let (status, message) = send(&web, "PUT", place, &[SAME_ORIGIN], "<html>");
        assert_eq!(status, 500);
        assert!(message.contains("didn't send a place"), "{message}");
        assert_eq!(get(&web, place, &[SAME_ORIGIN]), built);

        assert_eq!(
            send(&web, "PUT", place, &[SAME_ORIGIN], "<roblox!saved").0,
            200
        );
        let saved = fs::read_to_string(&web.settings.place).expect("place");
        assert_eq!(saved, "<roblox!saved");
        let folder = web.settings.place.parent().expect("parent");
        assert_eq!(fs::read_dir(folder).expect("folder").count(), 1);
        assert_eq!(send(&web, "DELETE", place, &[SAME_ORIGIN], "").0, 405);
    }

    #[tokio::test]
    async fn other_computers_get_nothing() {
        let root = tempfile::tempdir().expect("temp dir");
        let mut settings = settings(root.path());
        settings.host = IpAddr::V4(Ipv4Addr::UNSPECIFIED);
        let err = RustudioWeb::new(settings).await.err().expect("refused");
        assert!(err.to_string().contains("bridge.listen_host"), "{err}");
    }

    #[tokio::test]
    async fn leaves_other_requests_to_plugins() {
        let root = tempfile::tempdir().expect("temp dir");
        let next: EviRouter = Arc::new(|_| Some(Box::pin(async { text(200, "plugin") })));
        let router = Arc::new(web(root.path())).router(Some(next));
        for (path, status) in [
            ("/rustudios", 200),
            ("/other", 200),
            ("/rustudio/b.js", 404),
        ] {
            let request = EviRequest {
                method: "GET".to_string(),
                path: path.to_string(),
                query: None,
                headers: Vec::new(),
                body: Vec::new(),
            };
            assert_eq!(
                router(request).expect("answer").await.status,
                status,
                "{path}"
            );
        }
    }

    /// Whether the release still is what evi relies on, for moving to another version.
    #[tokio::test]
    #[ignore = "downloads Rustudio web"]
    async fn release_has_what_the_page_needs() {
        let folder = release::get().await.expect("release");
        let page = fs::read_to_string(folder.join("index.html")).expect("page");
        for needed in [
            "__rswPluginsIdb",
            "takeInitial",
            "loading_overlay",
            "rustudio_canvas",
        ] {
            assert!(page.contains(needed), "no {needed}");
        }
        let page = with_addition(&page, BODY).expect("page");
        let names = page
            .split(['\'', '"'])
            .filter_map(|part| part.strip_prefix("./rustudio-"));
        let mut count = 0;
        for name in names {
            let exists = ["", ".br"]
                .iter()
                .any(|extension| folder.join(format!("rustudio-{name}{extension}")).is_file());
            assert!(exists, "no rustudio-{name}");
            count += 1;
        }
        assert!(count >= 2, "the page has only {count} files");
    }
}
