//! The parts of Roblox's web APIs that evi uses.
//!
//! What passes, products, and badges need was learned from rblxsync, see
//! `licenses/rblxsync.txt`.

use std::env;
use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Result, bail};
use reqwest::multipart::{Form, Part};
use reqwest::{RequestBuilder, StatusCode};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::time::{Instant, sleep, sleep_until, timeout};

use super::items::{DISABLED, Item, Kind, devices_field};
use crate::config::{Creator, CreatorType, Device};
use crate::lock::{Field, Fields, Synced};

const ROBLOX: &str = "https://apis.roblox.com";
const BADGES: &str = "https://badges.roblox.com";
const DEVELOP: &str = "https://develop.roblox.com";
/// Replaces Roblox with a server on this computer, for tests.
const TEST_SERVER_VAR: &str = "EVI_ROBLOX_TEST_SERVER";

const MAX_ATTEMPTS: u32 = 6;
/// Errors are less likely to go away than a rate limit.
const MAX_ATTEMPTS_AFTER_ERROR: u32 = 3;
/// Waiting any longer for a rate limit is something to ask people about.
const MAX_WAIT: Duration = Duration::from_secs(120);
/// How long Roblox gets to process an upload.
const PROCESSING_TIME: Duration = Duration::from_secs(180);
/// `evi dev` waits for this before it starts.
const START_PLACE_TIME: Duration = Duration::from_secs(5);
const MAX_NAME_LENGTH: usize = 50;
/// Roblox fails to make a badge while it is still busy with the last one.
const PAUSE_AFTER_BADGE: Duration = Duration::from_secs(3);

/// Roblox's Baseplate, which a new place is a copy of.
const BASEPLATE: u64 = 95206881;
/// Roblox's names for the devices that a game is playable on.
const DEVICES: [(Device, &str); 5] = [
    (Device::Computer, "desktopEnabled"),
    (Device::Phone, "mobileEnabled"),
    (Device::Tablet, "tabletEnabled"),
    (Device::Console, "consoleEnabled"),
    (Device::Vr, "vrEnabled"),
];

/// Why a request didn't work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Roblox didn't want this one, with an HTTP status if there is one. Others
    /// can still work.
    Request(Option<u16>, String),
    /// The key isn't good enough, so other requests would fail as well.
    Key(String),
    /// Every other request would fail as well.
    Everything(String),
}

impl std::error::Error for Failure {}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::Request(Some(status), message) => write!(f, "{message} ({status})"),
            Failure::Request(None, message)
            | Failure::Key(message)
            | Failure::Everything(message) => f.write_str(message),
        }
    }
}

pub struct Client {
    http: reqwest::Client,
    base: String,
    badges_base: String,
    develop_base: String,
    key: String,
    /// Nothing is sent before this time, after Roblox asked to slow down.
    resume_at: Mutex<Option<Instant>>,
    pause: Duration,
}

/// A file to upload.
pub struct NewAsset<'a> {
    pub name: &'a str,
    /// Roblox's name for the type, such as `Image`.
    pub kind: &'static str,
    pub mime: &'static str,
    pub data: &'a [u8],
    pub creator: Creator,
    /// Let everyone use it, which Roblox wants for the pictures of a game.
    pub is_open: bool,
}

/// The game itself, as Roblox has it.
pub struct GameInfo {
    pub settings: Synced,
    /// The place that players start in.
    pub start: u64,
    pub owner: Option<Creator>,
}

/// A picture on the game's page. It can also be a video.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preview {
    pub id: u64,
    pub alt_text: String,
}

/// What became of an upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Progress {
    /// Roblox is working on it. Ask again with this name.
    Processing(String),
    Done {
        id: u64,
        rejected: bool,
    },
    /// Roblox looked at the file and doesn't take it.
    Refused(String),
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Operation {
    #[serde(default)]
    path: String,
    #[serde(default)]
    operation_id: String,
    #[serde(default)]
    done: bool,
    error: Option<OperationError>,
    response: Option<Asset>,
}

#[derive(Deserialize)]
struct OperationError {
    #[serde(default)]
    message: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Asset {
    /// A number in the reference and a string in practice.
    asset_id: Value,
    moderation_result: Option<Moderation>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Moderation {
    #[serde(default)]
    moderation_state: String,
}

/// The place that players of a game start in. Roblox tells this to everyone, also
/// for a private game, so it takes no key.
pub async fn start_place(universe: u64) -> Result<u64> {
    let client = Client::new(String::new())?;
    let url = format!("{}/v1/universes/{universe}", client.develop_base);
    let request = client.send(Repeat::Public, || client.http.get(&url));
    let Ok(body) = timeout(START_PLACE_TIME, request).await else {
        bail!("Roblox takes too long to answer");
    };
    let body = body?;
    serde_json::from_str::<Value>(&body)
        .ok()
        .and_then(|game| game["rootPlaceId"].as_u64())
        .filter(|id| *id != 0)
        .ok_or_else(|| unexpected(&body).into())
}

impl Client {
    pub fn new(key: String) -> Result<Self> {
        let test_server = match env::var(TEST_SERVER_VAR) {
            // The key must never go to a server somewhere else.
            Ok(url) if url.starts_with("http://127.0.0.1:") => Some(url),
            Ok(url) => bail!("{TEST_SERVER_VAR} has to be on 127.0.0.1, not {url}"),
            Err(_) => None,
        };
        Ok(Self {
            http: reqwest::Client::builder()
                .user_agent(concat!("evi/", env!("CARGO_PKG_VERSION")))
                .timeout(Duration::from_secs(300))
                .build()?,
            pause: match test_server {
                Some(_) => Duration::ZERO,
                None => PAUSE_AFTER_BADGE,
            },
            base: test_server.clone().unwrap_or_else(|| ROBLOX.to_string()),
            badges_base: test_server.clone().unwrap_or_else(|| BADGES.to_string()),
            develop_base: test_server.unwrap_or_else(|| DEVELOP.to_string()),
            key,
            resume_at: Mutex::new(None),
        })
    }

    /// Upload a file. Roblox usually has to process it before it has an ID.
    pub async fn create_asset(&self, asset: &NewAsset<'_>) -> Result<Progress, Failure> {
        let creator = match asset.creator.kind {
            CreatorType::User => json!({ "userId": asset.creator.id.to_string() }),
            CreatorType::Group => json!({ "groupId": asset.creator.id.to_string() }),
        };
        // Roblox refuses the upload if it would cost any Robux.
        let mut context = json!({ "creator": creator, "expectedPrice": 0 });
        if asset.is_open {
            context["assetPrivacy"] = "openUse".into();
        }
        let request = json!({
            "assetType": asset.kind,
            "displayName": display_name(asset.name),
            "description": "Uploaded by evi",
            "creationContext": context,
        })
        .to_string();
        let url = format!("{}/assets/v1/assets", self.base);

        let body = self
            .send(Repeat::OnlyIfRefused, || {
                let file = Part::bytes(asset.data.to_vec())
                    .file_name(asset.name.to_string())
                    .mime_str(asset.mime)
                    .expect("Asphalt's MIME types are valid");
                let form = Form::new()
                    .text("request", request.clone())
                    .part("fileContent", file);
                self.http.post(&url).multipart(form)
            })
            .await?;
        read_operation(&body)
    }

    /// Wait until Roblox is done with an upload. `None` when Roblox doesn't
    /// know it anymore.
    pub async fn finish_asset(&self, operation: &str) -> Result<Option<Progress>, Failure> {
        let url = format!("{}/assets/v1/{operation}", self.base);
        let deadline = Instant::now() + PROCESSING_TIME;
        let mut wait = Duration::from_millis(500);
        loop {
            let body = match self.send(Repeat::Always, || self.http.get(&url)).await {
                Err(Failure::Request(Some(400 | 404), _)) => return Ok(None),
                result => result?,
            };
            let progress = read_operation(&body)?;
            if !matches!(progress, Progress::Processing(_)) || Instant::now() > deadline {
                return Ok(Some(progress));
            }
            sleep(wait).await;
            wait = (wait * 2).min(Duration::from_secs(5));
        }
    }

    /// Every pass, product, badge, or place that the game has. Disabled badges
    /// are missing, see [`Self::badge`], and places only have their name.
    pub async fn list(&self, kind: Kind, universe: u64) -> Result<Vec<Synced>, Failure> {
        let (url, repeat, limit, token) = match kind {
            Kind::Badge | Kind::Place => {
                let (base, table) = match kind {
                    Kind::Badge => (&self.badges_base, "badges"),
                    _ => (&self.develop_base, "places"),
                };
                (
                    format!("{base}/v1/universes/{universe}/{table}"),
                    Repeat::Public,
                    ("limit", "100"),
                    "cursor",
                )
            }
            _ => (
                format!("{}/creator", self.items_url(kind, universe)),
                Repeat::Always,
                ("pageSize", "50"),
                "pageToken",
            ),
        };
        let mut items = Vec::new();
        let mut next: Option<String> = None;
        loop {
            let body = self
                .send(repeat, || {
                    let request = self.http.get(&url).query(&[limit]);
                    match &next {
                        Some(next) => request.query(&[(token, next)]),
                        None => request,
                    }
                })
                .await?;
            let page: Value = serde_json::from_str(&body).map_err(|_| unexpected(&body))?;
            let list = ["gamePasses", "developerProducts", "data"]
                .iter()
                .find_map(|name| page[*name].as_array())
                .ok_or_else(|| unexpected(&body))?;
            for item in list {
                items.push(read_item(kind, item).ok_or_else(|| unexpected(&item.to_string()))?);
            }
            let following = ["nextPageToken", "nextPageCursor"]
                .iter()
                .find_map(|name| page[*name].as_str())
                .filter(|following| !following.is_empty())
                .map(str::to_string);
            if following.is_none() || following == next {
                return Ok(items);
            }
            next = following;
        }
    }

    /// A single badge of the game, which may be disabled.
    pub async fn badge(&self, universe: u64, id: u64) -> Result<Option<Synced>, Failure> {
        let url = format!("{}/v1/badges/{id}", self.badges_base);
        let body = match self.send(Repeat::Public, || self.http.get(&url)).await {
            Err(Failure::Request(Some(400 | 404), _)) => return Ok(None),
            result => result?,
        };
        let badge: Value = serde_json::from_str(&body).map_err(|_| unexpected(&body))?;
        if badge["awardingUniverse"]["id"].as_u64() != Some(universe) {
            return Ok(None);
        }
        Ok(read_item(Kind::Badge, &badge))
    }

    /// The settings of the game. Its name, description, and number of players are
    /// those of the place that players start in.
    pub async fn game(&self, universe: u64) -> Result<GameInfo, Failure> {
        let game = self.get_json(&self.universe_url(universe)).await?;
        let start = game["rootPlace"]
            .as_str()
            .and_then(|path| path.rsplit('/').next()?.parse().ok())
            .ok_or_else(|| unexpected(&game.to_string()))?;
        let mut fields = self.place(universe, start).await?.fields;
        if let Some(size) = fields.remove("server_size") {
            fields.insert("max_players".to_string(), size);
        }
        let devices = DEVICES
            .iter()
            .filter(|(_, name)| game[*name].as_bool() == Some(true))
            .map(|(device, _)| *device)
            .collect();
        fields.insert("playable_devices".to_string(), devices_field(devices));
        let cost = match game["privateServerPriceRobux"].as_u64() {
            Some(robux) => robux.into(),
            None => DISABLED.into(),
        };
        fields.insert("private_server_cost".to_string(), cost);
        let owner = [("group", CreatorType::Group), ("user", CreatorType::User)]
            .into_iter()
            .find_map(|(name, kind)| {
                let id = game[name].as_str()?.rsplit('/').next()?.parse().ok()?;
                Some(Creator { kind, id })
            });
        let id = universe;
        Ok(GameInfo {
            settings: Synced { id, fields },
            start,
            owner,
        })
    }

    pub async fn place(&self, universe: u64, id: u64) -> Result<Synced, Failure> {
        let place = self.get_json(&self.place_url(universe, id)).await?;
        let mut fields = Fields::new();
        for (name, field) in [("displayName", "name"), ("description", "description")] {
            let text = place[name].as_str().unwrap_or_default();
            fields.insert(field.to_string(), text.into());
        }
        if let Some(size) = place["serverSize"].as_u64() {
            fields.insert("server_size".to_string(), size.into());
        }
        Ok(Synced { id, fields })
    }

    /// Add a copy of the Baseplate to the game and return its ID.
    pub async fn create_place(&self, universe: u64) -> Result<u64, Failure> {
        let url = format!(
            "{}/universes/v1/user/universes/{universe}/places",
            self.base
        );
        let body = json!({ "templatePlaceId": BASEPLATE });
        let created = self
            .send(Repeat::OnlyIfRefused, || self.http.post(&url).json(&body))
            .await?;
        let json: Value = serde_json::from_str(&created).map_err(|_| unexpected(&created))?;
        json["placeId"].as_u64().ok_or_else(|| unexpected(&created))
    }

    /// Wait until a new place can be changed.
    pub async fn wait_for_place(&self, universe: u64, id: u64) {
        for _ in 0..15 {
            if self.place(universe, id).await.is_ok() {
                return;
            }
            sleep(Duration::from_secs(2)).await;
        }
    }

    pub async fn update_place(
        &self,
        universe: u64,
        id: u64,
        fields: &Fields,
    ) -> Result<(), Failure> {
        let mut body = serde_json::Map::new();
        for (field, value) in fields {
            let name = match field.as_str() {
                "name" => "displayName",
                "server_size" | "max_players" => "serverSize",
                name => name,
            };
            body.insert(name.to_string(), to_json(value));
        }
        self.patch(&self.place_url(universe, id), body).await
    }

    /// Change the settings that belong to the game and not to a place.
    pub async fn update_game(&self, universe: u64, fields: &Fields) -> Result<(), Failure> {
        let mut body = serde_json::Map::new();
        if let Some(Field::Text(devices)) = fields.get("playable_devices") {
            for (device, name) in DEVICES {
                let device = devices_field(vec![device]);
                let is_on = devices.split(", ").any(|on| device == on.into());
                body.insert(name.to_string(), is_on.into());
            }
        }
        if let Some(cost) = fields.get("private_server_cost") {
            let cost = match cost {
                Field::Number(robux) => json!(robux),
                _ => Value::Null,
            };
            body.insert("privateServerPriceRobux".to_string(), cost);
        }
        self.patch(&self.universe_url(universe), body).await
    }

    /// Change exactly the given fields. Roblox clears one that is null, but only
    /// understands that when the field is named and then left out.
    async fn patch(
        &self,
        url: &str,
        mut body: serde_json::Map<String, Value>,
    ) -> Result<(), Failure> {
        let mask = body.keys().cloned().collect::<Vec<_>>().join(",");
        body.retain(|_, value| !value.is_null());
        self.send(Repeat::Always, || {
            self.http
                .patch(url)
                .query(&[("updateMask", &mask)])
                .json(&body)
        })
        .await?;
        Ok(())
    }

    /// Put a place file in front of players. Returns the number of the version.
    pub async fn publish(
        &self,
        universe: u64,
        place: u64,
        data: &[u8],
        is_xml: bool,
    ) -> Result<u64, Failure> {
        let url = format!(
            "{}/universes/v1/{universe}/places/{place}/versions",
            self.base
        );
        let mime = match is_xml {
            true => "application/xml",
            false => "application/octet-stream",
        };
        let body = self
            .send(Repeat::OnlyIfRefused, || {
                self.http
                    .post(&url)
                    .query(&[("versionType", "Published")])
                    .header("content-type", mime)
                    .body(data.to_vec())
            })
            .await?;
        let json: Value = serde_json::from_str(&body).map_err(|_| unexpected(&body))?;
        json["versionNumber"]
            .as_u64()
            .ok_or_else(|| unexpected(&body))
    }

    /// The pictures on the page of the game, in order.
    pub async fn previews(&self, start: u64) -> Result<Vec<Preview>, Failure> {
        let url = format!("{}/assets/v1/assets/{start}?readMask=previews", self.base);
        let place = self.get_json(&url).await?;
        let previews = place["previews"].as_array().into_iter().flatten();
        Ok(previews
            .filter_map(|preview| {
                let path = preview["asset"].as_str()?.strip_prefix("assets/")?;
                Some(Preview {
                    id: path.split('/').next()?.parse().ok()?,
                    alt_text: preview["altText"].as_str().unwrap_or_default().to_string(),
                })
            })
            .collect())
    }

    /// Change what the start place shows of the game: its `icon` or `previews`.
    pub async fn update_start(&self, start: u64, field: &str, value: Value) -> Result<(), Failure> {
        let url = format!("{}/assets/v1/assets/{start}", self.base);
        let request = json!({ "assetId": start, field: value }).to_string();
        let body = self
            .send(Repeat::Always, || {
                self.http
                    .patch(&url)
                    .query(&[("updateMask", field)])
                    .multipart(Form::new().text("request", request.clone()))
            })
            .await?;
        self.finish(read_operation(&body)?).await?;
        Ok(())
    }

    /// Wait for the end of an upload or change, and return the ID.
    pub async fn finish(&self, progress: Progress) -> Result<u64, Failure> {
        let progress = match progress {
            Progress::Processing(operation) => {
                self.finish_asset(&operation).await?.ok_or_else(|| {
                    Failure::Request(None, "Roblox forgot what it was doing".to_string())
                })?
            }
            progress => progress,
        };
        match progress {
            Progress::Done { rejected: true, .. } => Err(Failure::Request(
                None,
                "Roblox's moderation rejected it".to_string(),
            )),
            Progress::Done { id, .. } => Ok(id),
            Progress::Refused(message) => Err(Failure::Request(None, message)),
            Progress::Processing(_) => Err(Failure::Request(
                None,
                "Roblox is still busy with it, sync again in a while".to_string(),
            )),
        }
    }

    /// The set of pictures on Roblox's home page: its name, and its pictures.
    pub async fn home_page(&self, universe: u64) -> Result<Option<(String, Vec<String>)>, Failure> {
        let url = self.home_page_url(universe, "personalization?status=Active");
        let sets = self.get_json(&url).await?;
        let is_active = |value: &Value| value.as_str() != Some("Inactive");
        let sets = sets["personalizedConfigs"].as_array().into_iter().flatten();
        Ok(sets
            .filter(|set| is_active(&set["personalizedConfigStatus"]))
            .find_map(|set| {
                let images = set["thumbnails"].as_array().into_iter().flatten();
                let ids = images
                    .filter(|image| is_active(&image["personalizedThumbnailStatus"]))
                    .filter_map(|image| to_text(&image["homepageThumbnailId"]))
                    .collect();
                Some((to_text(&set["id"])?, ids))
            }))
    }

    pub async fn upload_to_home_page(&self, universe: u64, png: &[u8]) -> Result<String, Failure> {
        let url = self.home_page_url(universe, "thumbnails/uploads");
        let body = self
            .send(Repeat::OnlyIfRefused, || {
                let form = Form::new().part("files", self::png(png));
                self.http.post(&url).multipart(form)
            })
            .await?;
        let json: Value = serde_json::from_str(&body).map_err(|_| unexpected(&body))?;
        let operation = json["fileToOperationIdDict"]
            .as_object()
            .and_then(|operations| operations.values().find_map(to_text))
            .ok_or_else(|| unexpected(&body))?;

        let url = self.home_page_url(universe, "thumbnails/uploads/status");
        let deadline = Instant::now() + PROCESSING_TIME;
        while Instant::now() < deadline {
            let body = self
                .send(Repeat::Always, || {
                    self.http.get(&url).query(&[("operationIds", &operation)])
                })
                .await?;
            let status: Value = serde_json::from_str(&body).map_err(|_| unexpected(&body))?;
            // Only finished uploads are in there.
            let done = &status["uploadThumbnailStatusDict"][&operation];
            if done["moderationStatus"].as_str() == Some("Rejected") {
                return Err(Failure::Request(
                    None,
                    "Roblox's moderation rejected it".to_string(),
                ));
            }
            if let Some(id) = to_text(&done["homepageThumbnailId"]) {
                return Ok(id);
            }
            sleep(Duration::from_secs(1)).await;
        }
        Err(Failure::Request(
            None,
            "Roblox is still busy with a thumbnail. Look for it in the Creator Hub before you \
             sync again, or it goes up twice"
                .to_string(),
        ))
    }

    /// Show these pictures, and no others. A set that is there already keeps its
    /// statistics.
    pub async fn set_home_page(
        &self,
        universe: u64,
        set: Option<&str>,
        images: &[String],
    ) -> Result<(), Failure> {
        let (action, body) = match set {
            Some(id) => (
                "update",
                json!({ "id": id, "homepageThumbnailIds": images }),
            ),
            None => ("create", json!({ "homepageThumbnailIds": images })),
        };
        let url = self.home_page_url(universe, &format!("personalization/{action}"));
        let repeat = match set {
            Some(_) => Repeat::Always,
            None => Repeat::OnlyIfRefused,
        };
        self.send(repeat, || self.http.post(&url).json(&body))
            .await?;
        Ok(())
    }

    fn home_page_url(&self, universe: u64, rest: &str) -> String {
        format!(
            "{}/thumbnail-personalization-api/v1/universes/{universe}/{rest}",
            self.base
        )
    }

    async fn get_json(&self, url: &str) -> Result<Value, Failure> {
        let body = self.send(Repeat::Always, || self.http.get(url)).await?;
        serde_json::from_str(&body).map_err(|_| unexpected(&body))
    }

    fn universe_url(&self, universe: u64) -> String {
        format!("{}/cloud/v2/universes/{universe}", self.base)
    }

    fn place_url(&self, universe: u64, place: u64) -> String {
        format!("{}/places/{place}", self.universe_url(universe))
    }

    /// How many badges the game can still get for free today.
    pub async fn free_badges(&self, universe: u64) -> Result<u64, Failure> {
        let url = format!(
            "{}/v1/universes/{universe}/free-badges-quota",
            self.badges_base
        );
        let body = self.send(Repeat::Public, || self.http.get(&url)).await?;
        body.trim().parse().map_err(|_| unexpected(&body))
    }

    /// Make a new one and return its ID. `payer` is who pays for a badge, and
    /// `cost` the most Robux that it may cost.
    pub async fn create(
        &self,
        universe: u64,
        item: &Item,
        payer: CreatorType,
        cost: u64,
    ) -> Result<u64, Failure> {
        let url = match item.kind {
            Kind::Badge => format!("{}/legacy-badges/v1/universes/{universe}/badges", self.base),
            kind => self.items_url(kind, universe),
        };
        let mut fields = item.fields.clone();
        fields
            .entry("description".to_string())
            .or_insert_with(|| "".into());
        if item.kind == Kind::Pass && fields.contains_key("price") {
            // Roblox would take it off sale otherwise.
            fields
                .entry("is_for_sale".to_string())
                .or_insert_with(|| true.into());
        }
        let body = self
            .send(Repeat::OnlyIfRefused, || {
                let mut form = form(&fields);
                if item.kind == Kind::Badge {
                    let payer = match payer {
                        CreatorType::User => "1",
                        CreatorType::Group => "2",
                    };
                    form = form
                        .text("paymentSourceType", payer)
                        // Roblox refuses the badge if it costs anything else.
                        .text("expectedCost", cost.to_string());
                }
                if let Some(icon) = &item.icon {
                    let name = match item.kind {
                        Kind::Badge => "files",
                        _ => "imageFile",
                    };
                    form = form.part(name, png(icon));
                }
                self.http.post(&url).multipart(form)
            })
            .await?;
        if item.kind == Kind::Badge {
            sleep(self.pause).await;
        }
        serde_json::from_str(&body)
            .ok()
            .and_then(|created| item_id(&created))
            .ok_or_else(|| unexpected(&body))
    }

    /// Change the given fields. What isn't given stays as it is.
    pub async fn update(
        &self,
        universe: u64,
        id: u64,
        kind: Kind,
        fields: &Fields,
        icon: Option<&[u8]>,
    ) -> Result<(), Failure> {
        if kind == Kind::Badge {
            if fields.keys().any(|field| field != "icon") {
                let url = format!("{}/legacy-badges/v1/badges/{id}", self.base);
                let body: serde_json::Map<_, _> = parameters(fields)
                    .map(|(name, value)| (name.to_string(), to_json(value)))
                    .collect();
                self.send(Repeat::Always, || self.http.patch(&url).json(&body))
                    .await?;
            }
            if let Some(icon) = icon {
                let url = format!("{}/legacy-publish/v1/badges/{id}/icon", self.base);
                self.send(Repeat::Always, || {
                    let form = Form::new().part("request.files", png(icon));
                    self.http.post(&url).multipart(form)
                })
                .await?;
            }
            return Ok(());
        }

        let url = format!("{}/{id}", self.items_url(kind, universe));
        self.send(Repeat::Always, || {
            let form = match icon {
                Some(icon) => form(fields).part("imageFile", png(icon)),
                None => form(fields),
            };
            self.http.patch(&url).multipart(form)
        })
        .await?;
        Ok(())
    }

    fn items_url(&self, kind: Kind, universe: u64) -> String {
        match kind {
            Kind::Pass => format!(
                "{}/game-passes/v1/universes/{universe}/game-passes",
                self.base
            ),
            Kind::Product => format!(
                "{}/developer-products/v2/universes/{universe}/developer-products",
                self.base
            ),
            _ => unreachable!("only passes and products share their address"),
        }
    }

    /// Send a request, slowing down when Roblox asks for it.
    async fn send(
        &self,
        repeat: Repeat,
        make: impl Fn() -> RequestBuilder,
    ) -> Result<String, Failure> {
        let mut attempt = 0;
        loop {
            attempt += 1;
            loop {
                let resume_at = *self.resume_at.lock().unwrap();
                match resume_at {
                    Some(at) if at > Instant::now() => sleep_until(at).await,
                    _ => break,
                }
            }

            let last = attempt == MAX_ATTEMPTS;
            let may_repeat = repeat != Repeat::OnlyIfRefused && attempt < MAX_ATTEMPTS_AFTER_ERROR;
            let backoff = Duration::from_secs(1 << (attempt - 1));
            let request = make();
            // Roblox refuses the public parts to a key that isn't made for them.
            let request = match repeat {
                Repeat::Public => request,
                _ => request.header("x-api-key", &self.key),
            };
            let response = match request.send().await {
                Ok(response) => response,
                Err(_) if may_repeat => {
                    sleep(backoff).await;
                    continue;
                }
                Err(err) => {
                    let reason = err.without_url();
                    let mut cause: &dyn std::error::Error = &reason;
                    while let Some(source) = cause.source() {
                        cause = source;
                    }
                    return Err(Failure::Everything(format!("can't reach Roblox: {cause}")));
                }
            };

            let status = response.status();
            let wait = ["retry-after", "x-ratelimit-reset"]
                .iter()
                .filter_map(|name| response.headers().get(*name))
                .find_map(|value| value.to_str().ok()?.trim().parse().ok())
                .map(Duration::from_secs);
            let body = response.text().await.unwrap_or_default();
            if status.is_success() {
                return Ok(body);
            }

            let message = error_message(&body);
            match status {
                StatusCode::TOO_MANY_REQUESTS => {
                    let wait = wait.unwrap_or(backoff);
                    if last || wait > MAX_WAIT {
                        return Err(Failure::Everything(format!(
                            "Roblox doesn't take any more right now: {message}. Try again later"
                        )));
                    }
                    let mut resume_at = self.resume_at.lock().unwrap();
                    let at = Instant::now() + wait;
                    if resume_at.is_none_or(|current| current < at) {
                        *resume_at = Some(at);
                        tracing::info!("Roblox asked to wait {} s", wait.as_secs());
                    }
                }
                StatusCode::UNAUTHORIZED => {
                    return Err(Failure::Key(format!(
                        "Roblox doesn't accept the API key: {message}"
                    )));
                }
                StatusCode::FORBIDDEN => {
                    return Err(Failure::Key(format!(
                        "the API key isn't allowed to do this: {message}"
                    )));
                }
                _ if status.is_server_error() && may_repeat => {
                    sleep(backoff).await;
                }
                _ => return Err(Failure::Request(Some(status.as_u16()), message)),
            }
        }
    }
}

/// When a request is sent again.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Repeat {
    Always,
    /// Always, and without the key.
    Public,
    /// Roblox may have done it although the answer was an error, and doing it
    /// twice would make two.
    OnlyIfRefused,
}

/// The names that Roblox has for our fields. An icon is a file instead.
fn parameters(fields: &Fields) -> impl Iterator<Item = (&str, &Field)> {
    fields
        .iter()
        .filter(|(name, _)| *name != "icon")
        .map(|(name, value)| match name.as_str() {
            "is_for_sale" => ("isForSale", value),
            "is_enabled" => ("enabled", value),
            name => (name, value),
        })
}

fn to_json(value: &Field) -> Value {
    match value {
        Field::Bool(value) => json!(value),
        Field::Number(value) => json!(value),
        Field::Text(value) => json!(value),
    }
}

fn form(fields: &Fields) -> Form {
    parameters(fields).fold(Form::new(), |form, (name, value)| {
        let value = match value {
            Field::Text(text) => text.clone(),
            value => value.to_string(),
        };
        form.text(name.to_string(), value)
    })
}

fn png(data: &[u8]) -> Part {
    Part::bytes(data.to_vec())
        .file_name("icon.png")
        .mime_str("image/png")
        .expect("a valid MIME type")
}

/// These endpoints send the same ID as text or as a number.
fn to_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) if !text.is_empty() => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// Roblox has a different name for the ID in almost every answer.
fn item_id(item: &Value) -> Option<u64> {
    [
        "id",
        "gamePassId",
        "productId",
        "developerProductId",
        "badgeId",
        "assetId",
    ]
    .iter()
    .map(|name| &item[*name])
    .find_map(|id| id.as_u64().or_else(|| id.as_str()?.parse().ok()))
}

fn read_item(kind: Kind, item: &Value) -> Option<Synced> {
    let mut fields = Fields::from([
        ("name".to_string(), item["name"].as_str()?.into()),
        (
            "description".to_string(),
            item["description"].as_str().unwrap_or_default().into(),
        ),
    ]);
    match kind {
        Kind::Badge => {
            fields.insert("is_enabled".to_string(), item["enabled"].as_bool()?.into());
        }
        Kind::Game | Kind::Thumbnails => return None,
        // The rest takes a request of its own.
        Kind::Place => {
            fields.remove("description");
        }
        Kind::Pass | Kind::Product => {
            if let Some(price) = item["priceInformation"]["defaultPriceInRobux"].as_u64() {
                fields.insert("price".to_string(), price.into());
            }
            if let Some(for_sale) = item["isForSale"].as_bool() {
                fields.insert("is_for_sale".to_string(), for_sale.into());
            }
        }
    }
    Some(Synced {
        id: item_id(item)?,
        fields,
    })
}

fn read_operation(body: &str) -> Result<Progress, Failure> {
    let unexpected = || unexpected(body);
    let operation: Operation = serde_json::from_str(body).map_err(|_| unexpected())?;
    if let Some(error) = operation.error {
        return Ok(Progress::Refused(error.message));
    }
    if let Some(asset) = operation.response {
        let id = match &asset.asset_id {
            Value::String(id) => id.parse().ok(),
            id => id.as_u64(),
        };
        return Ok(Progress::Done {
            id: id.ok_or_else(unexpected)?,
            rejected: asset
                .moderation_result
                .is_some_and(|result| result.moderation_state.eq_ignore_ascii_case("rejected")),
        });
    }
    let id = match operation.path.strip_prefix("operations/") {
        Some(id) => id,
        None => &operation.operation_id,
    };
    // The ID becomes part of an address.
    let is_id = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if operation.done || id.is_empty() || !id.chars().all(is_id) {
        return Err(unexpected());
    }
    Ok(Progress::Processing(format!("operations/{id}")))
}

fn unexpected(body: &str) -> Failure {
    Failure::Request(
        None,
        format!(
            "Roblox gave an answer that evi can't read: {}",
            shorten(body)
        ),
    )
}

/// Open Cloud describes errors as `{"message": …}` or `{"errors": [{"message": …}]}`.
fn error_message(body: &str) -> String {
    let json: Value = serde_json::from_str(body).unwrap_or_default();
    [&json["message"], &json["errors"][0]["message"]]
        .into_iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .find(|message| !message.is_empty())
        .map(|message| message.trim_end_matches('.').to_string())
        .unwrap_or_else(|| match body.trim() {
            "" => "no reason given".to_string(),
            body => shorten(body),
        })
}

fn shorten(text: &str) -> String {
    const MAX: usize = 200;
    match text.char_indices().nth(MAX) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_string(),
    }
}

/// Roblox only takes short names, and the end of a file name says the most.
fn display_name(name: &str) -> String {
    let skip = name.chars().count().saturating_sub(MAX_NAME_LENGTH);
    name.chars().skip(skip).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_became_of_an_upload() {
        let read = |body: Value| read_operation(&body.to_string());
        assert_eq!(
            read(json!({ "path": "operations/a-1", "operationId": "a-1", "done": false })),
            Ok(Progress::Processing("operations/a-1".to_string()))
        );
        assert_eq!(
            read(json!({ "operationId": "a-1" })),
            Ok(Progress::Processing("operations/a-1".to_string()))
        );
        assert_eq!(
            read(json!({ "done": true, "response": { "assetId": "12" } })),
            Ok(Progress::Done {
                id: 12,
                rejected: false
            })
        );
        assert_eq!(
            read(json!({ "done": true, "response": {
                "assetId": 12, "moderationResult": { "moderationState": "Rejected" } } })),
            Ok(Progress::Done {
                id: 12,
                rejected: true
            })
        );
        assert_eq!(
            read(json!({ "done": true, "error": { "code": 3, "message": "Bad file" } })),
            Ok(Progress::Refused("Bad file".to_string()))
        );
        assert!(read(json!({ "path": "operations/../../users" })).is_err());
        assert!(read_operation("<html>").is_err());
    }

    #[test]
    fn finds_the_message_in_an_error() {
        assert_eq!(error_message(r#"{"code":3,"message":"No."}"#), "No");
        assert_eq!(
            error_message(r#"{"errors":[{"message":"Invalid API Key"}]}"#),
            "Invalid API Key"
        );
        assert_eq!(error_message(""), "no reason given");
        assert_eq!(error_message("Bad Gateway"), "Bad Gateway");
    }

    #[test]
    fn long_names_keep_their_end() {
        assert_eq!(display_name("coin.png"), "coin.png");
        let long = format!("{}é.png", "a".repeat(80));
        assert_eq!(display_name(&long).chars().count(), MAX_NAME_LENGTH);
        assert!(display_name(&long).ends_with("aé.png"));
    }
}
