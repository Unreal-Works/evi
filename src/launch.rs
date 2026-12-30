//! Binds the Roblox Studio instance launched by `evi dev` to the dev server
//! started by the same evi process.
//!
//! Plugins can't see Studio's command line or process ID, so the only channel
//! between evi and the Studio it spawns is the place file itself. Before
//! launching Studio, evi stamps a random per-process token (plus the server
//! address) into the place as a Workspace attribute. The plugin reads and
//! strips it on load, then presents it to `/evi/launch/claim` together with a
//! claim ID that it generates once per plugin load.
//!
//! The server accepts exactly one claim ID per token. That gives two
//! guarantees:
//! - A Studio that didn't load this exact stamped place can't auto-connect,
//!   because it never sees the token.
//! - If a second Studio opens the same stamped file (or it gets copied), its
//!   claim ID won't match, so it's rejected. Reconnects from the original
//!   plugin present the same claim ID and keep working.

use std::env;
use std::fs;
use std::io::{BufWriter, Cursor, Write};
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rbx_dom_weak::types::{Attributes, Variant};
use rbx_dom_weak::{InstanceBuilder, WeakDom};
use serde::{Deserialize, Serialize};

/// Workspace attribute the plugin looks for. Workspace always exists in an
/// edit DataModel, and Rojo already uses Workspace attributes for its own
/// playtest auto-connect handoff.
pub const LAUNCH_ATTRIBUTE: &str = "__EviLaunch";

/// How long `evi dev` waits for a previously launched Studio instance to
/// reclaim its saved launch ticket before assuming it was closed and spawning
/// a new Studio window. Refused localhost POSTs from Windows Studio take about
/// 2.2s to fail plus the plugin retry delay, so leave room for a full cycle.
pub const RECONNECT_GRACE_PERIOD: Duration = Duration::from_secs(6);

/// Bumped if the payload shape changes so older plugins ignore newer stamps.
const PAYLOAD_VERSION: u32 = 1;

/// What the files with saved launches start with, since Studio and Rustudio web can be
/// open for the same project.
const STUDIO: &str = "launch";
const RUSTUDIO_WEB: &str = "launch-web";

const TOKEN_BYTES: usize = 32;
const MAX_CLAIM_ID_LEN: usize = 128;

#[derive(Debug, Serialize)]
struct LaunchPayload<'a> {
    version: u32,
    token: &'a str,
    host: &'a str,
    port: u16,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistedLaunch {
    version: u32,
    project: String,
    token: String,
    claim_id: String,
    host: String,
    port: u16,
}

#[derive(Debug, Clone)]
struct LaunchPersistence {
    path: PathBuf,
    project: String,
    host: String,
    port: u16,
}

impl LaunchPersistence {
    fn for_project(name: &str, project_path: &Path, host: IpAddr, port: u16) -> Result<Self> {
        let project = canonical_project_key(project_path)?;
        let hash = blake3_legacy::hash(project.as_bytes()).to_hex();
        let path = state_dir().join(format!("{name}-{hash}.json"));
        Ok(Self {
            path,
            project,
            host: plugin_host(host),
            port,
        })
    }

    #[cfg(test)]
    fn at_path(path: PathBuf, project: &str, host: IpAddr, port: u16) -> Self {
        Self {
            path,
            project: project.to_string(),
            host: plugin_host(host),
            port,
        }
    }

    fn load_matching(&self) -> Option<PersistedLaunch> {
        let raw = fs::read_to_string(&self.path).ok()?;
        let saved: PersistedLaunch = serde_json::from_str(&raw).ok()?;
        if saved.version != PAYLOAD_VERSION {
            return None;
        }
        if saved.project != self.project || saved.host != self.host || saved.port != self.port {
            return None;
        }
        if saved.token.is_empty() || saved.claim_id.is_empty() {
            return None;
        }
        Some(saved)
    }

    fn save(&self, token: &str, claim_id: &str) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create {}", parent.display()))?;
            }
        }
        let payload = serde_json::to_vec(&PersistedLaunch {
            version: PAYLOAD_VERSION,
            project: self.project.clone(),
            token: token.to_string(),
            claim_id: claim_id.to_string(),
            host: self.host.clone(),
            port: self.port,
        })?;

        let tmp_path = tmp_sibling(&self.path);
        let write_result = (|| -> Result<()> {
            let mut options = fs::OpenOptions::new();
            options.write(true).create(true).truncate(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options
                .open(&tmp_path)
                .with_context(|| format!("failed to create {}", tmp_path.display()))?;
            file.write_all(&payload)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(err);
        }

        fs::rename(&tmp_path, &self.path).with_context(|| {
            let _ = fs::remove_file(&tmp_path);
            format!("failed to replace {}", self.path.display())
        })
    }

    fn clear(&self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn canonical_project_key(project_path: &Path) -> Result<String> {
    let absolute = if project_path.is_absolute() {
        project_path.to_path_buf()
    } else {
        env::current_dir()
            .context("failed to read current directory for launch state")?
            .join(project_path)
    };
    let canonical = fs::canonicalize(&absolute).unwrap_or(absolute);
    Ok(canonical.to_string_lossy().into_owned())
}

fn state_dir() -> PathBuf {
    if let Some(dir) = env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("evi");
    }
    cache_dir()
}

/// Folder for what evi can always make again.
pub fn cache_dir() -> PathBuf {
    #[cfg(windows)]
    if let Some(dir) = env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("evi");
    }
    #[cfg(unix)]
    if let Some(dir) = env::var_os("XDG_CACHE_HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(dir).join("evi");
    }
    #[cfg(unix)]
    if let Some(home) = env::var_os("HOME").filter(|v| !v.is_empty()) {
        return PathBuf::from(home).join(".cache").join("evi");
    }
    env::temp_dir().join("evi")
}

fn generate_token() -> Result<String> {
    let mut bytes = [0u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes)
        .map_err(|err| anyhow::anyhow!("failed to generate launch token: {err}"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClaimOutcome {
    /// First claim for this token, the caller now owns the launch.
    Granted,
    /// The plugin that already owns the launch is reconnecting.
    Renewed,
    WrongToken,
    InvalidClaimId,
    /// Another plugin instance already owns this launch.
    AlreadyClaimed,
}

impl ClaimOutcome {
    pub fn is_ok(self) -> bool {
        matches!(self, Self::Granted | Self::Renewed)
    }

    pub fn reason(self) -> Option<&'static str> {
        match self {
            Self::Granted | Self::Renewed => None,
            Self::WrongToken => Some("launch token does not belong to this evi dev server"),
            Self::InvalidClaimId => Some("invalid claim ID"),
            Self::AlreadyClaimed => {
                Some("this evi launch was already claimed by another Roblox Studio instance")
            }
        }
    }
}

struct LaunchState {
    token: String,
    claimed_by: Option<String>,
    reattaching: bool,
    reclaimed: bool,
}

pub struct LaunchTicket {
    state: Mutex<LaunchState>,
    reclaimed_notify: Condvar,
    persistence: Option<LaunchPersistence>,
}

impl LaunchTicket {
    #[cfg(test)]
    pub fn generate() -> Result<Self> {
        Ok(Self::from_token(generate_token()?))
    }

    /// Load a matching persisted launch for this project so an already open
    /// Studio can reclaim it, or generate a fresh ticket if none is saved.
    pub fn load_or_generate(project_path: &Path, host: IpAddr, port: u16) -> Result<Self> {
        let persistence = LaunchPersistence::for_project(STUDIO, project_path, host, port)?;
        Ok(Self::load_or_generate_with_persistence(persistence)?)
    }

    /// The same for Rustudio web, which connects next to a Studio.
    pub fn load_or_generate_web(project_path: &Path, host: IpAddr, port: u16) -> Result<Self> {
        let persistence = LaunchPersistence::for_project(RUSTUDIO_WEB, project_path, host, port)?;
        Ok(Self::load_or_generate_with_persistence(persistence)?)
    }

    /// Load a matching persisted launch without generating a new one. Used when
    /// `evi dev` is configured not to open Studio itself, so it can still talk
    /// to a Studio instance it launched earlier in the same project.
    pub fn load_existing(project_path: &Path, host: IpAddr, port: u16) -> Option<Self> {
        let persistence = LaunchPersistence::for_project(STUDIO, project_path, host, port).ok()?;
        Self::load_existing_with_persistence(persistence)
    }

    fn load_or_generate_with_persistence(persistence: LaunchPersistence) -> Result<Self> {
        if let Some(existing) = Self::load_existing_with_persistence(persistence.clone()) {
            return Ok(existing);
        }
        Ok(Self {
            state: Mutex::new(LaunchState {
                token: generate_token()?,
                claimed_by: None,
                reattaching: false,
                reclaimed: false,
            }),
            reclaimed_notify: Condvar::new(),
            persistence: Some(persistence),
        })
    }

    fn load_existing_with_persistence(persistence: LaunchPersistence) -> Option<Self> {
        let saved = persistence.load_matching()?;
        Some(Self {
            state: Mutex::new(LaunchState {
                token: saved.token,
                claimed_by: Some(saved.claim_id),
                reattaching: true,
                reclaimed: false,
            }),
            reclaimed_notify: Condvar::new(),
            persistence: Some(persistence),
        })
    }

    #[cfg(test)]
    fn from_token(token: String) -> Self {
        Self {
            state: Mutex::new(LaunchState {
                token,
                claimed_by: None,
                reattaching: false,
                reclaimed: false,
            }),
            reclaimed_notify: Condvar::new(),
            persistence: None,
        }
    }

    /// Returns true if this ticket was restored from a previous `evi dev` run
    /// and is waiting for that Studio instance to reclaim it.
    pub fn is_reattaching(&self) -> bool {
        self.lock_state().reattaching
    }

    /// Wait up to `timeout` for the previously launched Studio to reclaim this
    /// ticket. Returns true as soon as it reconnects, or false if time runs out.
    pub fn wait_for_reclaim(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock_state();
        while state.reattaching && !state.reclaimed {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, wait_result) = self
                .reclaimed_notify
                .wait_timeout(state, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state = next;
            if wait_result.timed_out() && !state.reclaimed {
                return false;
            }
        }
        state.reclaimed
    }

    /// Discard the restored launch binding and generate a fresh token before
    /// spawning a new Studio instance.
    pub fn rotate(&self) -> Result<()> {
        let new_token = generate_token()?;
        {
            let mut state = self.lock_state();
            state.token = new_token;
            state.claimed_by = None;
            state.reattaching = false;
            state.reclaimed = false;
        }
        if let Some(persistence) = &self.persistence {
            persistence.clear();
        }
        Ok(())
    }

    pub fn claim(&self, token: &str, claim_id: &str) -> ClaimOutcome {
        let (outcome, to_persist) = {
            let mut state = self.lock_state();
            if !constant_time_eq(token.as_bytes(), state.token.as_bytes()) {
                return ClaimOutcome::WrongToken;
            }
            if claim_id.is_empty() || claim_id.len() > MAX_CLAIM_ID_LEN {
                return ClaimOutcome::InvalidClaimId;
            }

            match state.claimed_by.as_deref() {
                None => {
                    state.claimed_by = Some(claim_id.to_string());
                    (ClaimOutcome::Granted, Some(state.token.clone()))
                }
                Some(owner) if owner == claim_id => {
                    if state.reattaching && !state.reclaimed {
                        state.reclaimed = true;
                        self.reclaimed_notify.notify_all();
                    }
                    (ClaimOutcome::Renewed, None)
                }
                Some(_) => (ClaimOutcome::AlreadyClaimed, None),
            }
        };

        if let (Some(persistence), Some(token)) = (&self.persistence, to_persist) {
            if let Err(err) = persistence.save(&token, claim_id) {
                tracing::warn!(%err, "failed to save evi launch state for reconnect");
            }
        }

        outcome
    }

    /// Write the launch token into a local place file so that only the Studio
    /// instance that opens it can claim this server.
    pub fn stamp_place(&self, place: &Path, host: IpAddr, port: u16) -> Result<()> {
        let token = self.lock_state().token.clone();
        let host = plugin_host(host);
        let payload = serde_json::to_string(&LaunchPayload {
            version: PAYLOAD_VERSION,
            token: &token,
            host: &host,
            port,
        })?;
        stamp_place_file(place, &payload)
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, LaunchState> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// The address Studio should use to reach the server. Loopback and wildcard
/// binds map to `localhost`, matching the Rojo plugin default, which also
/// reaches WSL2 through its localhost forwarding.
pub fn plugin_host(host: IpAddr) -> String {
    if host.is_loopback() || host.is_unspecified() {
        "localhost".to_string()
    } else if let IpAddr::V6(v6) = host {
        format!("[{v6}]")
    } else {
        host.to_string()
    }
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Clone, Copy)]
enum PlaceFormat {
    Binary,
    Xml,
}

fn place_format(path: &Path) -> Result<PlaceFormat> {
    match path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
        .as_deref()
    {
        Some("rbxl") => Ok(PlaceFormat::Binary),
        Some("rbxlx") => Ok(PlaceFormat::Xml),
        _ => bail!(
            "cannot stamp {}: expected a .rbxl or .rbxlx place file",
            path.display()
        ),
    }
}

fn stamp_place_file(path: &Path, payload: &str) -> Result<()> {
    let format = place_format(path)?;
    let bytes = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    let mut dom = decode_place(format, &bytes)
        .with_context(|| format!("failed to decode place file {}", path.display()))?;

    set_workspace_attribute(&mut dom, LAUNCH_ATTRIBUTE, payload);

    // Write next to the target and rename so a failed write never truncates
    // the user's place file.
    let tmp_path = tmp_sibling(path);
    let write_result = (|| -> Result<()> {
        let file = fs::File::create(&tmp_path)
            .with_context(|| format!("failed to create {}", tmp_path.display()))?;
        let mut writer = BufWriter::new(file);
        encode_place(format, &dom, &mut writer)?;
        let file = writer.into_inner().map_err(|err| err.into_error())?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_result {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.context(format!("failed to write stamped place {}", path.display())));
    }

    fs::rename(&tmp_path, path).with_context(|| {
        let _ = fs::remove_file(&tmp_path);
        format!("failed to replace {}", path.display())
    })
}

fn tmp_sibling(path: &Path) -> PathBuf {
    let mut name = path
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(format!(".evi-{}.tmp", std::process::id()));
    path.with_file_name(name)
}

fn decode_place(format: PlaceFormat, bytes: &[u8]) -> Result<WeakDom> {
    Ok(match format {
        PlaceFormat::Binary => rbx_binary::from_reader(Cursor::new(bytes))?,
        PlaceFormat::Xml => rbx_xml::from_reader(
            Cursor::new(bytes),
            // Keep properties rbx_xml doesn't know about instead of dropping them.
            rbx_xml::DecodeOptions::new()
                .property_behavior(rbx_xml::DecodePropertyBehavior::ReadUnknown),
        )?,
    })
}

fn encode_place(format: PlaceFormat, dom: &WeakDom, writer: impl std::io::Write) -> Result<()> {
    let roots = dom.root().children().to_vec();
    match format {
        PlaceFormat::Binary => rbx_binary::to_writer(writer, dom, &roots)?,
        PlaceFormat::Xml => rbx_xml::to_writer(
            writer,
            dom,
            &roots,
            rbx_xml::EncodeOptions::new()
                .property_behavior(rbx_xml::EncodePropertyBehavior::WriteUnknown),
        )?,
    }
    Ok(())
}

fn set_workspace_attribute(dom: &mut WeakDom, key: &str, value: &str) {
    let root = dom.root_ref();
    let existing = dom.root().children().iter().copied().find(|child| {
        dom.get_by_ref(*child)
            .is_some_and(|inst| inst.class == "Workspace")
    });
    // Rojo builds only include services that the project maps, so Workspace
    // may be missing. Studio fills in defaults for a bare Workspace.
    let workspace = existing.unwrap_or_else(|| {
        dom.insert(
            root,
            InstanceBuilder::new("Workspace").with_name("Workspace"),
        )
    });

    let instance = dom
        .get_by_ref_mut(workspace)
        .expect("workspace ref was just resolved");
    let mut attributes = match instance.properties.remove(&"Attributes".into()) {
        Some(Variant::Attributes(attributes)) => attributes,
        _ => Attributes::new(),
    };
    attributes.insert(key.to_string(), Variant::String(value.to_string()));
    instance
        .properties
        .insert("Attributes".into(), Variant::Attributes(attributes));
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn read_attribute(dom: &WeakDom, key: &str) -> Option<String> {
        let workspace = dom
            .root()
            .children()
            .iter()
            .filter_map(|child| dom.get_by_ref(*child))
            .find(|inst| inst.class == "Workspace")?;
        match workspace.properties.get(&"Attributes".into())? {
            Variant::Attributes(attrs) => attribute_string(attrs.get(key)?),
            _ => None,
        }
    }

    /// String attributes decode as `BinaryString`, the same wire type that
    /// Studio exposes as a Luau string.
    pub(crate) fn attribute_string(value: &Variant) -> Option<String> {
        match value {
            Variant::String(value) => Some(value.clone()),
            Variant::BinaryString(value) => {
                String::from_utf8(AsRef::<[u8]>::as_ref(value).to_vec()).ok()
            }
            _ => None,
        }
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("evi-launch-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn claim_is_bound_to_first_claimant() {
        let ticket = LaunchTicket::from_token("secret".into());
        assert_eq!(ticket.claim("nope", "a"), ClaimOutcome::WrongToken);
        assert_eq!(ticket.claim("secret", ""), ClaimOutcome::InvalidClaimId);
        assert_eq!(ticket.claim("secret", "a"), ClaimOutcome::Granted);
        assert_eq!(ticket.claim("secret", "a"), ClaimOutcome::Renewed);
        assert_eq!(ticket.claim("secret", "b"), ClaimOutcome::AlreadyClaimed);
        assert_eq!(ticket.claim("wrong", "a"), ClaimOutcome::WrongToken);
    }

    #[test]
    fn generated_tokens_are_unique() {
        let a = LaunchTicket::generate().unwrap();
        let b = LaunchTicket::generate().unwrap();
        let token_a = a.lock_state().token.clone();
        let token_b = b.lock_state().token.clone();
        assert_eq!(token_a.len(), TOKEN_BYTES * 2);
        assert_ne!(token_a, token_b);
    }

    #[test]
    fn persisted_launch_round_trips_and_reclaims() {
        let dir = temp_dir("persist");
        let state_path = dir.join("launch.json");
        let localhost: IpAddr = "127.0.0.1".parse().unwrap();

        let p = LaunchPersistence::at_path(
            state_path.clone(),
            "/proj/default.project.json",
            localhost,
            34872,
        );
        assert!(LaunchTicket::load_existing_with_persistence(p.clone()).is_none());

        let first = LaunchTicket::load_or_generate_with_persistence(p.clone()).unwrap();
        assert!(!first.is_reattaching());
        let first_token = first.lock_state().token.clone();
        assert!(!state_path.exists());

        // Persisted only after a Studio actually claims the launch.
        assert_eq!(first.claim(&first_token, "studio-1"), ClaimOutcome::Granted);
        assert!(state_path.exists());

        // Restarting with the same project, host, and port restores the ticket.
        let restarted = LaunchTicket::load_or_generate_with_persistence(p.clone()).unwrap();
        assert!(restarted.is_reattaching());
        assert_eq!(
            restarted.claim(&first_token, "studio-2"),
            ClaimOutcome::AlreadyClaimed
        );
        assert_eq!(
            restarted.claim("wrong", "studio-1"),
            ClaimOutcome::WrongToken
        );
        assert!(!restarted.wait_for_reclaim(Duration::from_millis(20)));

        // Reclaim from the original Studio wakes wait_for_reclaim right away.
        let restarted = std::sync::Arc::new(restarted);
        let waiter = std::sync::Arc::clone(&restarted);
        let handle = std::thread::spawn(move || waiter.wait_for_reclaim(Duration::from_secs(2)));
        std::thread::sleep(Duration::from_millis(25));
        assert_eq!(
            restarted.claim(&first_token, "studio-1"),
            ClaimOutcome::Renewed
        );
        assert!(handle.join().unwrap());

        // Different project, host, or port must not reuse the saved launch.
        let other_project = LaunchPersistence::at_path(
            state_path.clone(),
            "/other/default.project.json",
            localhost,
            34872,
        );
        let other_port = LaunchPersistence::at_path(
            state_path.clone(),
            "/proj/default.project.json",
            localhost,
            34873,
        );
        let other_host = LaunchPersistence::at_path(
            state_path.clone(),
            "/proj/default.project.json",
            "192.168.1.5".parse().unwrap(),
            34872,
        );
        assert!(LaunchTicket::load_existing_with_persistence(other_project).is_none());
        assert!(LaunchTicket::load_existing_with_persistence(other_port).is_none());
        assert!(LaunchTicket::load_existing_with_persistence(other_host).is_none());

        // Unspecified host normalizes to localhost and still matches loopback.
        let any_host = LaunchPersistence::at_path(
            state_path.clone(),
            "/proj/default.project.json",
            "0.0.0.0".parse().unwrap(),
            34872,
        );
        assert!(LaunchTicket::load_existing_with_persistence(any_host).is_some());

        // Rotating clears the old claim and saved file so a fresh Studio can take over.
        restarted.rotate().unwrap();
        assert!(!restarted.is_reattaching());
        assert!(!state_path.exists());
        let second_token = restarted.lock_state().token.clone();
        assert_ne!(second_token, first_token);
        assert_eq!(
            restarted.claim(&first_token, "studio-1"),
            ClaimOutcome::WrongToken
        );
        assert_eq!(
            restarted.claim(&second_token, "studio-2"),
            ClaimOutcome::Granted
        );
        assert!(state_path.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stamps_binary_place_preserving_existing_attributes() {
        let dir = temp_dir("binary");
        let place = dir.join("game.rbxl");

        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root = dom.root_ref();
        dom.insert(
            root,
            InstanceBuilder::new("Workspace")
                .with_name("Workspace")
                .with_property(
                    "Attributes",
                    Attributes::new().with("Keep", Variant::Bool(true)),
                ),
        );
        dom.insert(
            root,
            InstanceBuilder::new("ReplicatedStorage").with_name("ReplicatedStorage"),
        );
        let mut out = Vec::new();
        encode_place(PlaceFormat::Binary, &dom, &mut out).unwrap();
        fs::write(&place, out).unwrap();

        let ticket = LaunchTicket::from_token("abc".into());
        ticket
            .stamp_place(&place, "127.0.0.1".parse().unwrap(), 4242)
            .unwrap();

        let stamped = decode_place(PlaceFormat::Binary, &fs::read(&place).unwrap()).unwrap();
        let payload = read_attribute(&stamped, LAUNCH_ATTRIBUTE).expect("launch attribute");
        let json: serde_json::Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(json["token"], "abc");
        assert_eq!(json["host"], "localhost");
        assert_eq!(json["port"], 4242);
        assert_eq!(json["version"], PAYLOAD_VERSION);

        let workspace = stamped
            .root()
            .children()
            .iter()
            .filter_map(|c| stamped.get_by_ref(*c))
            .find(|i| i.class == "Workspace")
            .unwrap();
        let Some(Variant::Attributes(attrs)) = workspace.properties.get(&"Attributes".into())
        else {
            panic!("missing attributes");
        };
        assert_eq!(attrs.get("Keep"), Some(&Variant::Bool(true)));
        assert_eq!(stamped.root().children().len(), 2);
        assert!(!tmp_sibling(&place).exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn stamps_xml_place_and_creates_missing_workspace() {
        let dir = temp_dir("xml");
        let place = dir.join("game.rbxlx");

        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root = dom.root_ref();
        dom.insert(
            root,
            InstanceBuilder::new("ReplicatedStorage").with_name("ReplicatedStorage"),
        );
        let mut out = Vec::new();
        encode_place(PlaceFormat::Xml, &dom, &mut out).unwrap();
        fs::write(&place, out).unwrap();

        let ticket = LaunchTicket::from_token("xyz".into());
        ticket
            .stamp_place(&place, "0.0.0.0".parse().unwrap(), 1)
            .unwrap();

        let stamped = decode_place(PlaceFormat::Xml, &fs::read(&place).unwrap()).unwrap();
        let payload = read_attribute(&stamped, LAUNCH_ATTRIBUTE).expect("launch attribute");
        assert!(payload.contains("\"xyz\""));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_non_place_files() {
        let ticket = LaunchTicket::from_token("t".into());
        assert!(
            ticket
                .stamp_place(Path::new("model.rbxm"), "127.0.0.1".parse().unwrap(), 1)
                .is_err()
        );
    }
}
