//! Stands in for Roblox's Open Cloud, so that no test uploads anything.
#![allow(dead_code)] // Every test file uses its own share of this.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;

use serde_json::{Value, json};

#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

impl Request {
    pub fn is_upload(&self) -> bool {
        self.method == "POST" && self.path == "/assets/v1/assets"
    }

    /// The JSON next to an uploaded file.
    pub fn json(&self) -> serde_json::Value {
        let body = String::from_utf8_lossy(&self.body);
        let start = body.find('{').expect("request has JSON");
        let mut values = serde_json::Deserializer::from_str(&body[start..]).into_iter();
        values.next().expect("JSON").expect("valid JSON")
    }

    /// The name of the uploaded file.
    pub fn file(&self) -> String {
        self.json()["displayName"].as_str().unwrap().to_string()
    }

    /// A text field of a form.
    pub fn field(&self, name: &str) -> Option<String> {
        let body = String::from_utf8_lossy(&self.body).into_owned();
        let start = body.find(&format!("name=\"{name}\""))?;
        let (_, value) = body[start..].split_once("\r\n\r\n")?;
        Some(value.split("\r\n--").next()?.to_string())
    }

    pub fn contains(&self, bytes: &[u8]) -> bool {
        self.body.windows(bytes.len()).any(|part| part == bytes)
    }
}

pub struct Response {
    pub status: u16,
    pub headers: Vec<(&'static str, &'static str)>,
    pub body: String,
}

impl Response {
    pub fn new(status: u16, body: impl ToString) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: body.to_string(),
        }
    }
}

pub struct Roblox {
    pub url: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Roblox {
    /// Answer every request with `answer`, which also gets the requests that
    /// came before it.
    pub fn start(
        answer: impl Fn(&Request, &[Request]) -> Response + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("free port");
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = requests.clone();
        let answer = Arc::new(answer);
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (seen, answer) = (seen.clone(), answer.clone());
                thread::spawn(move || {
                    let Some(request) = read(&stream) else {
                        return;
                    };
                    let response = {
                        let mut seen = seen.lock().unwrap();
                        let response = answer(&request, &seen);
                        seen.push(request);
                        response
                    };
                    write(stream, &response);
                });
            }
        });
        Self { url, requests }
    }

    /// Takes every upload and needs a moment for each. IDs count up from 1001.
    pub fn working() -> Self {
        Self::start(accept)
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }

    pub fn uploads(&self) -> Vec<Request> {
        let mut uploads = self.requests();
        uploads.retain(Request::is_upload);
        uploads
    }
}

/// A game with passes, products, and badges that can be changed.
#[derive(Default)]
pub struct Game {
    /// By the last part of the address, such as `game-passes`.
    pub items: BTreeMap<String, Vec<Value>>,
    /// Badges that the list leaves out.
    pub disabled: Vec<Value>,
    pub free_badges: u64,
    /// The game's own settings, and its places by their ID.
    pub universe: Value,
    pub places: BTreeMap<u64, Value>,
    /// The icon and previews of the start place.
    pub pictures: Value,
    pub home_page: Vec<String>,
    /// Answers every request to an address with this in it with an error.
    pub broken: Option<(&'static str, u16)>,
    pub last_id: u64,
}

pub const UNIVERSE: u64 = 5;

impl Game {
    pub fn start(self) -> (Roblox, Arc<Mutex<Game>>) {
        let game = Arc::new(Mutex::new(self));
        let state = game.clone();
        let roblox = Roblox::start(move |request, before| {
            let mut game = state.lock().unwrap();
            // Places are assets as well, and hold the pictures of the game.
            let start = "/assets/v1/assets/50";
            if request.path.starts_with("/assets/") && !request.path.starts_with(start) {
                return accept(request, before);
            }
            game.answer(request)
        });
        (roblox, game)
    }

    fn answer(&mut self, request: &Request) -> Response {
        let path = request.path.split('?').next().unwrap();
        if let Some((part, status)) = self.broken
            && path.contains(part)
        {
            return Response::new(status, r#"{"message":"No."}"#);
        }
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        let list_name = |table: &str| match table {
            "game-passes" => "gamePasses",
            _ => "developerProducts",
        };
        match (request.method.as_str(), parts.as_slice()) {
            ("GET", [_, _, "universes", "5", table, "creator"]) => {
                // Two pages, to see that evi reads all of them.
                let all = self.items.get(*table).cloned().unwrap_or_default();
                let half = all.len() / 2;
                let body = if request.path.contains("pageToken=more") {
                    json!({ list_name(table): all[half..], "nextPageToken": "" })
                } else {
                    json!({ list_name(table): all[..half], "nextPageToken": "more" })
                };
                Response::new(200, body)
            }
            ("POST", [_, _, "universes", "5", "badges"]) => {
                let free = self.free_badges > 0;
                if request.field("expectedCost").unwrap() != if free { "0" } else { "100" } {
                    return Response::new(403, r#"{"errors":[{"code":18,"message":"Cost"}]}"#);
                }
                self.free_badges = self.free_badges.saturating_sub(1);
                let id = self.next_id();
                self.items.entry("badges".into()).or_default().push(json!({
                    "id": id,
                    "name": request.field("name"),
                    "description": request.field("description"),
                    "enabled": true,
                }));
                Response::new(200, json!({ "id": id }))
            }
            ("POST", [_, _, "universes", "5", table]) => {
                let (table, id_name) = match *table {
                    "game-passes" => ("game-passes", "gamePassId"),
                    _ => ("developer-products", "productId"),
                };
                let id = self.next_id();
                let mut item = json!({ id_name: id, "priceInformation": null });
                apply(&mut item, request);
                self.items.entry(table.into()).or_default().push(item);
                Response::new(200, json!({ id_name: id }))
            }
            ("PATCH", [_, _, "universes", "5", table, id]) if *table != "places" => {
                let id: u64 = id.parse().unwrap();
                let found = self.items.get_mut(*table).unwrap().iter_mut().find(|item| {
                    item["gamePassId"].as_u64().or(item["productId"].as_u64()) == Some(id)
                });
                match found {
                    Some(item) => apply(item, request),
                    None => return Response::new(404, ""),
                }
                Response::new(204, "")
            }
            ("PATCH", ["legacy-badges", "v1", "badges", id]) => {
                let id: u64 = id.parse().unwrap();
                let changes: Value = serde_json::from_slice(&request.body).unwrap();
                let badges = self.items.entry("badges".into()).or_default();
                let badge = badges.iter_mut().find(|badge| badge["id"] == id).unwrap();
                for (name, value) in changes.as_object().unwrap() {
                    badge[name] = value.clone();
                }
                Response::new(200, "{}")
            }
            ("POST", ["legacy-publish", "v1", "badges", _, "icon"]) => Response::new(200, "{}"),
            ("GET", ["v1", "universes", "5", "badges"]) => {
                let badges = self.items.get("badges").cloned().unwrap_or_default();
                Response::new(200, json!({ "data": badges, "nextPageCursor": null }))
            }
            ("GET", ["v1", "universes", "5", "free-badges-quota"]) => {
                Response::new(200, self.free_badges)
            }
            ("GET", ["v1", "badges", id]) => {
                let id: u64 = id.parse().unwrap();
                match self.disabled.iter().find(|badge| badge["id"] == id) {
                    Some(badge) => Response::new(200, badge),
                    None => Response::new(404, ""),
                }
            }
            ("GET", ["assets", "v1", "assets", "50"]) => Response::new(200, &self.pictures),
            ("PATCH", ["assets", "v1", "assets", "50"]) => {
                let (_, field) = request.path.split_once("updateMask=").expect("mask");
                self.pictures[field] = request.json()[field].clone();
                finished("50", "Approved")
            }
            (
                "GET",
                [
                    "thumbnail-personalization-api",
                    _,
                    _,
                    "5",
                    "personalization",
                ],
            ) => {
                let images: Vec<Value> = self
                    .home_page
                    .iter()
                    .map(|id| json!({ "homepageThumbnailId": id }))
                    .collect();
                let sets = match images.is_empty() {
                    true => json!([]),
                    false => json!([{ "id": 3, "thumbnails": images }]),
                };
                Response::new(200, json!({ "personalizedConfigs": sets }))
            }
            (
                "POST",
                [
                    "thumbnail-personalization-api",
                    _,
                    _,
                    "5",
                    "thumbnails",
                    "uploads",
                ],
            ) => {
                let id = self.next_id();
                Response::new(200, json!({ "fileToOperationIdDict": { "icon.png": id } }))
            }
            (
                "GET",
                [
                    "thumbnail-personalization-api",
                    _,
                    _,
                    "5",
                    "thumbnails",
                    "uploads",
                    "status",
                ],
            ) => {
                let (_, id) = request.path.split_once("operationIds=").expect("operation");
                let done = json!({ "homepageThumbnailId": format!("home-{id}") });
                Response::new(200, json!({ "uploadThumbnailStatusDict": { id: done } }))
            }
            (
                "POST",
                [
                    "thumbnail-personalization-api",
                    _,
                    _,
                    "5",
                    "personalization",
                    action,
                ],
            ) => {
                assert_eq!(*action == "create", self.home_page.is_empty());
                let body: Value = serde_json::from_slice(&request.body).unwrap();
                let ids = body["homepageThumbnailIds"].as_array().unwrap();
                self.home_page = ids
                    .iter()
                    .map(|id| id.as_str().unwrap().to_string())
                    .collect();
                Response::new(200, "\"3\"")
            }
            ("GET", ["cloud", "v2", "universes", "5"]) => Response::new(200, &self.universe),
            ("PATCH", ["cloud", "v2", "universes", "5"]) => {
                change(&mut self.universe, request);
                Response::new(200, "{}")
            }
            ("GET", ["v1", "universes", "5", "places"]) => {
                let places: Vec<Value> = self
                    .places
                    .iter()
                    .map(|(id, place)| json!({ "id": id, "name": place["displayName"] }))
                    .collect();
                Response::new(200, json!({ "data": places, "nextPageCursor": null }))
            }
            ("GET", ["cloud", "v2", "universes", "5", "places", id]) => {
                match self.places.get(&id.parse().unwrap()) {
                    Some(place) => Response::new(200, place),
                    None => Response::new(404, ""),
                }
            }
            ("PATCH", ["cloud", "v2", "universes", "5", "places", id]) => {
                let place = self.places.get_mut(&id.parse().unwrap()).unwrap();
                change(place, request);
                Response::new(200, "{}")
            }
            ("POST", ["universes", "v1", "user", "universes", "5", "places"]) => {
                let id = self.next_id();
                let place = json!({ "displayName": "Baseplate", "serverSize": 50 });
                self.places.insert(id, place);
                Response::new(200, json!({ "placeId": id }))
            }
            ("POST", ["universes", "v1", "5", "places", id, "versions"]) => {
                assert!(self.places.contains_key(&id.parse().unwrap()));
                Response::new(200, json!({ "versionNumber": 7 }))
            }
            _ => Response::new(404, format!("{} {path}", request.method)),
        }
    }

    fn next_id(&mut self) -> u64 {
        self.last_id += 1;
        500 + self.last_id
    }
}

/// Change what the mask names. A name without a value clears it.
fn change(item: &mut Value, request: &Request) {
    let (_, mask) = request.path.split_once("updateMask=").expect("mask");
    let body: Value = serde_json::from_slice(&request.body).unwrap();
    for name in mask.replace("%2C", ",").split(',') {
        assert!(
            !body.get(name).is_some_and(Value::is_null),
            "null is malformed"
        );
        item[name] = body[name].clone();
    }
}

/// Change a pass or product the way the form says.
fn apply(item: &mut Value, request: &Request) {
    for name in ["name", "description"] {
        if let Some(value) = request.field(name) {
            item[name] = value.into();
        }
    }
    if let Some(price) = request.field("price") {
        let price: u64 = price.parse().unwrap();
        item["priceInformation"] = json!({ "defaultPriceInRobux": price });
    }
    if let Some(for_sale) = request.field("isForSale") {
        item["isForSale"] = (for_sale == "true").into();
    }
}

/// What Roblox answers when all is well.
pub fn accept(request: &Request, before: &[Request]) -> Response {
    if request.is_upload() {
        let id = 1001 + before.iter().filter(|other| other.is_upload()).count();
        return Response::new(
            200,
            format!(r#"{{"path":"operations/op-{id}","operationId":"op-{id}","done":false}}"#),
        );
    }
    let Some(id) = request.path.strip_prefix("/assets/v1/operations/op-") else {
        return Response::new(404, "");
    };
    // Done when it is asked for the second time.
    if before.iter().any(|other| other.path == request.path) {
        finished(id, "Approved")
    } else {
        Response::new(
            200,
            format!(r#"{{"path":"operations/op-{id}","done":false}}"#),
        )
    }
}

pub fn finished(id: &str, moderation: &str) -> Response {
    Response::new(
        200,
        format!(
            r#"{{"path":"operations/op-{id}","done":true,"response":{{"assetId":"{id}",
            "moderationResult":{{"moderationState":"{moderation}"}}}}}}"#
        ),
    )
}

fn read(stream: &TcpStream) -> Option<Request> {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace().map(str::to_string);
    let (method, path) = (parts.next()?, parts.next()?);
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim().split_once(':') else {
            break;
        };
        headers.insert(name.to_lowercase(), value.trim().to_string());
    }
    let length = headers
        .get("content-length")
        .map_or(0, |length| length.parse().expect("length"));
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    Some(Request {
        method,
        path,
        headers,
        body,
    })
}

fn write(mut stream: TcpStream, response: &Response) {
    let mut head = format!(
        "HTTP/1.1 {} -\r\ncontent-length: {}\r\nconnection: close\r\n",
        response.status,
        response.body.len()
    );
    for (name, value) in &response.headers {
        head += &format!("{name}: {value}\r\n");
    }
    let _ = write!(stream, "{head}\r\n{}", response.body);
}
