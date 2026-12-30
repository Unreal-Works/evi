//! Rustudio web on the dev server, from the outside. A small stand-in takes the place
//! of the download.

mod common;
#[path = "common/studio.rs"]
mod studio;

use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Stdio};
use std::time::Duration;

use common::Project;
use studio::{SYNC_TIMEOUT, free_port, wait_until};

const ON: &str = "[rustudio]\nexperimental_web = { enabled = true }\n";
const SAME_ORIGIN: &str = "Sec-Fetch-Site: same-origin\r\n";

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
            .env("HOME", home(project))
            .env("LOCALAPPDATA", home(project))
            .env("XDG_RUNTIME_DIR", project.root.join("state"))
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("log"))
            .stderr(log)
            .spawn()
            .expect("evi runs");
        let dev = Self { project, port, evi };
        wait_until(SYNC_TIMEOUT, || {
            TcpStream::connect(("127.0.0.1", port)).ok()
        })
        .unwrap_or_else(|| panic!("evi dev never listened: {}", dev.log()));
        dev
    }

    fn log(&self) -> String {
        self.project.read("log.txt")
    }

    /// Status, head and body of the response.
    fn send(&self, method: &str, path: &str, headers: &str, body: &[u8]) -> (u16, String, Vec<u8>) {
        let mut stream = TcpStream::connect(("127.0.0.1", self.port)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(30)))
            .expect("timeout");
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{headers}\
             Content-Length: {}\r\nConnection: close\r\n\r\n",
            self.port,
            body.len()
        )
        .expect("request");
        stream.write_all(body).expect("body");
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).expect("response");
        let end = raw.windows(4).position(|part| part == b"\r\n\r\n");
        let body = raw.split_off(end.expect("response head") + 4);
        let head = String::from_utf8(raw).expect("response head");
        let status = head.split(' ').nth(1).and_then(|code| code.parse().ok());
        (status.expect("status"), head, body)
    }

    fn get(&self, path: &str, headers: &str) -> (u16, Vec<u8>) {
        let (status, _, body) = self.send("GET", path, headers, b"");
        (status, body)
    }
}

impl Drop for Dev<'_> {
    fn drop(&mut self) {
        let _ = self.evi.kill();
        let _ = self.evi.wait();
    }
}

fn home(project: &Project) -> PathBuf {
    project.root.join("home")
}

/// Where Studio keeps its plugins in that home.
fn roblox(project: &Project) -> PathBuf {
    home(project).join(match std::env::consts::OS {
        "windows" => "Roblox",
        "macos" => "Documents/Roblox",
        _ => {
            ".var/app/org.vinegarhq.Vinegar/data/vinegar/prefixes/studio/drive_c/users/me/\
              AppData/Local/Roblox"
        }
    })
}

/// Something for evi to find instead of downloading Rustudio.
fn pretend_download(project: &Project) {
    let cache = match cfg!(windows) {
        true => home(project).join("evi"),
        false => project.root.join("cache/evi"),
    };
    let folder = cache.join("rustudio-web/0.11.4-9ee1e9a5");
    fs::create_dir_all(&folder).expect("cache");
    let page = "<html><body><script>import '/rustudio-a.js';</script></body></html>";
    fs::write(folder.join("index.html"), page).expect("page");
    fs::write(folder.join("rustudio-a.js.br"), "code").expect("code");
}

fn text(body: Vec<u8>) -> String {
    String::from_utf8(body).expect("text")
}

#[test]
fn nothing_is_different_without_it() {
    let project = Project::new();
    let dev = Dev::start(&project);
    for path in ["/rustudio", "/rustudio/", "/rustudio/evi/place"] {
        assert_eq!(dev.get(path, SAME_ORIGIN).0, 404, "{path}");
    }
    assert!(!dev.log().contains("Rustudio"), "{}", dev.log());
    for cache in ["cache/evi/rustudio-web", "home/evi/rustudio-web"] {
        assert!(!project.root.join(cache).exists());
    }
    assert!(!project.path("build").exists());
}

#[test]
fn has_the_place_and_studios_plugins() {
    let project = Project::new();
    let config = project.read("evi.toml");
    project.write("evi.toml", format!("{config}\n{ON}"));
    pretend_download(&project);
    let plugins = roblox(&project).join("Plugins");
    fs::create_dir_all(plugins.join("Tools")).expect("plugins");
    fs::write(plugins.join("Tools/my tool.lua"), "print('hi')").expect("plugin");

    let dev = Dev::start(&project);
    let url = format!("http://127.0.0.1:{}/rustudio/", dev.port);
    wait_until(SYNC_TIMEOUT, || dev.log().contains(&url).then_some(()))
        .unwrap_or_else(|| panic!("{}", dev.log()));

    let page = text(dev.get("/rustudio/", "").1);
    assert!(page.contains("import './rustudio-a.js'"), "{page}");
    let plugin = "/rustudio/evi/plugin/local/Tools%2Fmy%20tool%2Elua";
    assert!(
        page.contains(plugin.trim_start_matches("/rustudio/")),
        "{page}"
    );
    let (status, head, code) = dev.send(
        "GET",
        "/rustudio/rustudio-a.js",
        "Accept-Encoding: br\r\n",
        b"",
    );
    assert_eq!((status, code.as_slice()), (200, &b"code"[..]));
    let head = head.to_ascii_lowercase();
    assert!(head.contains("content-encoding: br"), "{head}");
    assert!(head.contains("content-type: text/javascript"), "{head}");

    // Rojo turns other sites away, and this everything that isn't from the page.
    let place = "/rustudio/evi/place";
    for (site, status) in [
        ("", 403),
        ("Sec-Fetch-Site: cross-site\r\n", 404),
        ("Sec-Fetch-Site: same-site\r\n", 404),
    ] {
        for path in [place, plugin, "/rustudio/evi/plugin/evi"] {
            assert_eq!(dev.get(path, site).0, status, "{path} {site}");
        }
    }
    let (status, body) = dev.get(plugin, SAME_ORIGIN);
    assert_eq!((status, text(body)), (200, "print('hi')".to_string()));
    assert_eq!(
        dev.get("/rustudio/evi/plugin/local/log%2Etxt", SAME_ORIGIN)
            .0,
        404
    );

    // It has what the plugin needs to connect, which the file doesn't.
    let (status, stamped) = dev.get(place, SAME_ORIGIN);
    assert_eq!(status, 200, "{}", dev.log());
    let output = project.path("build/game.rbxl");
    let has_launch = |place: &[u8]| {
        let dom = rbx_binary::from_reader(place).expect("place");
        dom.descendants().any(|instance| {
            let mut values = instance.properties.values();
            values.any(|value| format!("{value:?}").contains("__EviLaunch"))
        })
    };
    let built = fs::read(&output).expect("place");
    assert!(has_launch(&stamped));
    assert!(!has_launch(&built));

    assert_eq!(dev.send("PUT", place, "", &built).0, 403);
    assert_eq!(dev.send("PUT", place, SAME_ORIGIN, b"not a place").0, 500);
    assert_eq!(fs::read(&output).expect("place"), built);
    assert_eq!(dev.send("PUT", place, SAME_ORIGIN, &stamped).0, 200);
    assert_eq!(fs::read(&output).expect("place"), stamped);

    let plugins: Vec<_> = fs::read_dir(plugins).expect("plugins").flatten().collect();
    assert_eq!(plugins.len(), 1, "evi added to Studio's plugins");
}
