//! The API key for Roblox. Only commands that talk to Roblox ask for it.

use std::env;

use anyhow::{Context, Result, bail};

use crate::config::{CreatorType, RbxConfig};

const KEY_VAR: &str = "ROBLOX_API_KEY";
const ENV_FILE: &str = ".env";

/// The key from the environment, or else from the project's `.env`.
pub fn find() -> Result<Option<String>> {
    let from_env = env::var(KEY_VAR).ok();
    let key = match from_env.filter(|key| !key.trim().is_empty()) {
        Some(key) => Some(key),
        None => from_file()?,
    };
    let Some(key) = key else {
        return Ok(None);
    };
    let key = key.trim();
    if !key.bytes().all(|byte| byte.is_ascii_graphic()) {
        bail!("{KEY_VAR} has characters in it that don't belong in a key");
    }
    Ok(Some(key.to_string()))
}

/// How to get a key that can do everything in `scopes`.
pub fn how_to_get(scopes: &[String]) -> String {
    format!(
        "Create a key here, the permissions are already filled in:\n     {}\n  2. Put it in \
         {ENV_FILE}, which must stay out of Git:\n     {KEY_VAR}=your-key",
        create_url(scopes)
    )
}

fn from_file() -> Result<Option<String>> {
    let entries = match dotenvy::from_path_iter(ENV_FILE) {
        Ok(entries) => entries,
        Err(err) if err.not_found() => return Ok(None),
        Err(err) => return Err(err).context("failed to read .env"),
    };
    for entry in entries {
        // The error would print the line, which may be a secret.
        let Ok((name, value)) = entry else {
            bail!("failed to read .env, one of its lines isn't NAME=value");
        };
        if name == KEY_VAR && !value.trim().is_empty() {
            return Ok(Some(value));
        }
    }
    Ok(None)
}

/// What a key has to be allowed to do for the project.
pub fn scopes(rbx: &RbxConfig, has_assets: bool) -> Vec<String> {
    let mut scopes = Vec::new();
    let has_icon = rbx.game.as_ref().is_some_and(|game| game.icon.is_some());
    let has_images = has_icon || rbx.thumbnails.is_some();
    if let Some(creator) = rbx.creator.filter(|_| has_assets || has_images) {
        scopes.push(match creator.kind {
            CreatorType::User => "asset:U:read,write".to_string(),
            CreatorType::Group => format!("asset:G{}:read,write", creator.id),
        });
    }
    let Some(universe) = rbx.universe else {
        return scopes;
    };
    if !rbx.passes.is_empty() {
        scopes.push(format!("game-pass:{universe}:read,write"));
    }
    if !rbx.products.is_empty() {
        scopes.push(format!("developer-product:{universe}:read,write"));
    }
    if !rbx.badges.is_empty() {
        // Roblox wants the second one for free badges as well.
        scopes.push(format!(
            "legacy-universe.badge:{universe}:write,manage-and-spend-robux"
        ));
        // For the icons.
        scopes.push("legacy-badge::manage".to_string());
    }
    if rbx.game.is_some() {
        scopes.push(format!("universe:{universe}:write"));
    }
    if rbx.game.is_some() || !rbx.places.is_empty() {
        scopes.push(format!("universe.place:{universe}:write"));
    }
    if rbx.thumbnails.is_some() {
        scopes.push(format!("universe.thumbnail:{universe}:read,write"));
    }
    // `evi rbx publish` works for every game.
    scopes.push(format!("universe-places:{universe}:write"));
    scopes
}

/// Roblox's page for a new key with the scopes already chosen.
fn create_url(scopes: &[String]) -> String {
    let mut url = "https://create.roblox.com/dashboard/credentials?prefill=1".to_string();
    for scope in scopes {
        url += "&scope=";
        url += &scope.replace(':', "%3A").replace(',', "%2C");
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Creator;

    #[test]
    fn the_link_asks_for_what_the_project_has() {
        let mut rbx = RbxConfig {
            creator: Some(Creator {
                kind: CreatorType::Group,
                id: 7,
            }),
            ..RbxConfig::default()
        };
        assert!(
            create_url(&scopes(&rbx, true)).ends_with("?prefill=1&scope=asset%3AG7%3Aread%2Cwrite")
        );
        assert!(scopes(&rbx, false).is_empty());

        rbx.creator = None;
        rbx.universe = Some(5);
        rbx.badges = toml::from_str("win.name = \"First Win\"").expect("badge");
        assert_eq!(
            scopes(&rbx, true),
            [
                "legacy-universe.badge:5:write,manage-and-spend-robux",
                "legacy-badge::manage",
                "universe-places:5:write"
            ]
        );
    }
}
