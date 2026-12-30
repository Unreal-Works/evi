pub mod protocol;

use std::io::Cursor;
use std::str::FromStr;
use std::sync::Arc;

use librojo::{
    EviHook, LiveRemoveRequest, LiveSyncbackRequest, ServeSession, syncback_live_instance,
    syncback_live_remove,
};
use rbx_dom_weak::types::Ref;
use serde::Serialize;

use crate::launch::{ClaimOutcome, LaunchTicket};
use crate::plugins::Plugins;
use crate::rojo_bridge::protocol::{
    ErrorResponse, EviLaunchClaimRequest, EviLaunchClaimResponse, EviRemoveInstanceRequest,
    EviSyncbackInstanceRequest, EviSyncbackResponse,
};
use crate::rustudio_web::RustudioWeb;

const HTTP_OK: u16 = 200;
const HTTP_BAD_REQUEST: u16 = 400;
const HTTP_INTERNAL_SERVER_ERROR: u16 = 500;

/// Build an in-process Rojo hook that routes Studio DataModel syncback calls
/// directly into Rojo's own syncback middleware using the live ServeSession,
/// and lets what this evi process launched claim the server: Studio, Rustudio web or both.
pub fn build_rojo_hook(
    syncback: bool,
    launches: Vec<Arc<LaunchTicket>>,
    plugins: Option<Arc<Plugins>>,
    rustudio_web: Option<Arc<RustudioWeb>>,
) -> EviHook {
    let router = plugins.as_ref().map(Plugins::router);
    EviHook {
        syncback,
        router: match rustudio_web {
            Some(web) => Some(web.router(router)),
            None => router,
        },
        handler: Some(Arc::new(move |session, path, body| match path {
            "/evi/syncback/instance" => Some(process_syncback_instance(session, syncback, body)),
            "/evi/syncback/remove" => Some(process_syncback_remove(session, syncback, body)),
            "/evi/launch/claim" => Some(process_launch_claim(&launches, body)),
            "/evi/plugins" => Some(process_plugins(plugins.as_deref()?, body)),
            _ => None,
        })),
    }
}

fn process_plugins(plugins: &Plugins, body: &[u8]) -> (u16, Vec<u8>) {
    match plugins.for_studio(body) {
        Ok(response) => (HTTP_OK, response),
        Err(err) => encode_msgpack(
            HTTP_BAD_REQUEST,
            &ErrorResponse::bad_request(format!("{err:#}")),
        ),
    }
}

fn process_launch_claim(launches: &[Arc<LaunchTicket>], body: &[u8]) -> (u16, Vec<u8>) {
    // Rejections use 200 with `ok = false` because the plugin's HTTP layer
    // discards the body of non-2xx responses, and the reason is worth showing.
    if launches.is_empty() {
        return encode_msgpack(
            HTTP_OK,
            &EviLaunchClaimResponse {
                ok: false,
                reason: Some("this evi dev server did not launch Roblox Studio".into()),
            },
        );
    }

    let request: EviLaunchClaimRequest = match rmp_serde::from_slice(body) {
        Ok(req) => req,
        Err(err) => {
            return encode_msgpack(
                HTTP_BAD_REQUEST,
                &ErrorResponse::bad_request(format!("invalid launch claim payload: {err}")),
            );
        }
    };

    // Each launch has a token of its own.
    let outcome = launches
        .iter()
        .map(|launch| launch.claim(&request.token, &request.claim_id))
        .find(|outcome| *outcome != ClaimOutcome::WrongToken)
        .unwrap_or(ClaimOutcome::WrongToken);
    match outcome {
        ClaimOutcome::Granted => {
            tracing::debug!("Roblox Studio launched by evi connected to the dev server")
        }
        ClaimOutcome::Renewed => tracing::debug!("launched Roblox Studio renewed its claim"),
        ClaimOutcome::AlreadyClaimed => tracing::warn!(
            "rejected auto-connect from another Roblox Studio instance that opened the launched place"
        ),
        ClaimOutcome::WrongToken | ClaimOutcome::InvalidClaimId => {
            tracing::debug!(?outcome, "rejected launch claim")
        }
    }

    encode_msgpack(
        HTTP_OK,
        &EviLaunchClaimResponse {
            ok: outcome.is_ok(),
            reason: outcome.reason().map(str::to_string),
        },
    )
}

fn process_syncback_instance(session: &ServeSession, enabled: bool, body: &[u8]) -> (u16, Vec<u8>) {
    if !enabled {
        return encode_msgpack(
            HTTP_OK,
            &EviSyncbackResponse {
                ok: false,
                path: None,
            },
        );
    }

    let request: EviSyncbackInstanceRequest = match rmp_serde::from_slice(body) {
        Ok(req) => req,
        Err(err) => {
            return encode_msgpack(
                HTTP_BAD_REQUEST,
                &ErrorResponse::bad_request(format!("invalid syncback payload: {err}")),
            );
        }
    };

    if request.session_id != session.session_id().to_string() {
        return encode_msgpack(
            HTTP_BAD_REQUEST,
            &ErrorResponse::bad_request("wrong session ID"),
        );
    }

    let dom = match rbx_binary::from_reader(Cursor::new(&request.model_contents)) {
        Ok(dom) => dom,
        Err(err) => {
            return encode_msgpack(
                HTTP_BAD_REQUEST,
                &ErrorResponse::bad_request(format!(
                    "failed to decode binary rbxm payload for '{}': {err}",
                    request.name
                )),
            );
        }
    };

    let live_req = LiveSyncbackRequest {
        instance_id: parse_optional_ref(request.instance_id.as_deref()),
        parent_id: parse_optional_ref(request.parent_id.as_deref()),
        parent_path: request.parent_path,
        name: request.name.clone(),
        old_name: request.old_name,
        dom,
    };

    match syncback_live_instance(session, live_req) {
        Ok(Some(path)) => {
            tracing::info!(
                name = %request.name,
                class = %request.class_name,
                path = %path.display(),
                "synced instance back to disk"
            );
            encode_msgpack(
                HTTP_OK,
                &EviSyncbackResponse {
                    ok: true,
                    path: Some(path.display().to_string()),
                },
            )
        }
        Ok(None) => encode_msgpack(
            HTTP_OK,
            &EviSyncbackResponse {
                ok: false,
                path: None,
            },
        ),
        Err(err) => {
            tracing::error!(%err, name = %request.name, "DataModel syncback failed");
            encode_msgpack(
                HTTP_INTERNAL_SERVER_ERROR,
                &ErrorResponse::internal_error(err.to_string()),
            )
        }
    }
}

fn process_syncback_remove(session: &ServeSession, enabled: bool, body: &[u8]) -> (u16, Vec<u8>) {
    if !enabled {
        return encode_msgpack(
            HTTP_OK,
            &EviSyncbackResponse {
                ok: false,
                path: None,
            },
        );
    }

    let request: EviRemoveInstanceRequest = match rmp_serde::from_slice(body) {
        Ok(req) => req,
        Err(err) => {
            return encode_msgpack(
                HTTP_BAD_REQUEST,
                &ErrorResponse::bad_request(format!("invalid remove payload: {err}")),
            );
        }
    };

    if request.session_id != session.session_id().to_string() {
        return encode_msgpack(
            HTTP_BAD_REQUEST,
            &ErrorResponse::bad_request("wrong session ID"),
        );
    }

    let live_req = LiveRemoveRequest {
        instance_id: parse_optional_ref(request.instance_id.as_deref()),
        parent_id: parse_optional_ref(request.parent_id.as_deref()),
        parent_path: request.parent_path,
        name: request.name.clone(),
    };

    match syncback_live_remove(session, live_req) {
        Ok(path) => {
            if let Some(ref removed) = path {
                tracing::info!(
                    name = %request.name,
                    path = %removed.display(),
                    "removed synced file for deleted instance"
                );
            }
            encode_msgpack(
                HTTP_OK,
                &EviSyncbackResponse {
                    ok: path.is_some(),
                    path: path.map(|p| p.display().to_string()),
                },
            )
        }
        Err(err) => {
            tracing::error!(%err, name = %request.name, "instance removal syncback failed");
            encode_msgpack(
                HTTP_INTERNAL_SERVER_ERROR,
                &ErrorResponse::internal_error(err.to_string()),
            )
        }
    }
}

fn parse_optional_ref(raw: Option<&str>) -> Option<Ref> {
    raw.and_then(|s| Ref::from_str(s).ok())
}

fn encode_msgpack<T: Serialize>(status: u16, value: &T) -> (u16, Vec<u8>) {
    match rmp_serde::to_vec_named(value) {
        Ok(bytes) => (status, bytes),
        Err(err) => (
            HTTP_INTERNAL_SERVER_ERROR,
            format!("failed to encode msgpack response: {err}").into_bytes(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use librojo::memofs::Vfs;
    use rbx_dom_weak::types::Variant;
    use rbx_dom_weak::{InstanceBuilder, WeakDom};
    use std::fs;

    fn encode_instance(inst: InstanceBuilder) -> Vec<u8> {
        let mut dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let root_id = dom.root_ref();
        dom.insert(root_id, inst);
        let children = dom.root().children().to_vec();
        let mut rbxm = Vec::new();
        rbx_binary::to_writer(&mut rbxm, &dom, &children).expect("encode rbxm");
        rbxm
    }

    #[test]
    fn launch_claim_route_only_accepts_first_claimant() {
        // Another one, such as that of Rustudio web, doesn't get in the way.
        let ticket = Arc::new(LaunchTicket::generate().unwrap());
        let launches = [
            Arc::new(LaunchTicket::generate().unwrap()),
            Arc::clone(&ticket),
        ];
        // The token is only reachable through the stamped place, so read it back from one.
        let dir = std::env::temp_dir().join(format!("evi-claim-route-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let place = dir.join("game.rbxl");
        let dom = WeakDom::new(InstanceBuilder::new("DataModel"));
        let mut bytes = Vec::new();
        rbx_binary::to_writer(&mut bytes, &dom, &[]).unwrap();
        fs::write(&place, bytes).unwrap();
        ticket
            .stamp_place(&place, "127.0.0.1".parse().unwrap(), 1)
            .unwrap();
        let stamped = rbx_binary::from_reader(fs::File::open(&place).unwrap()).unwrap();
        let workspace = stamped.get_by_ref(stamped.root().children()[0]).unwrap();
        let Some(Variant::Attributes(attrs)) = workspace.properties.get(&"Attributes".into())
        else {
            panic!("missing attributes");
        };
        let payload = attrs
            .get(crate::launch::LAUNCH_ATTRIBUTE)
            .and_then(crate::launch::tests::attribute_string)
            .expect("missing launch attribute");
        let token = serde_json::from_str::<serde_json::Value>(&payload).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();

        let claim = |token: &str, claim_id: &str| {
            let body = rmp_serde::to_vec_named(&EviLaunchClaimRequest {
                token: token.into(),
                claim_id: claim_id.into(),
            })
            .unwrap();
            let (status, resp) = process_launch_claim(&launches, &body);
            let resp: EviLaunchClaimResponse = rmp_serde::from_slice(&resp).unwrap();
            (status, resp.ok)
        };

        assert_eq!(claim("bogus", "studio-a"), (HTTP_OK, false));
        assert_eq!(claim(&token, "studio-a"), (HTTP_OK, true));
        assert_eq!(claim(&token, "studio-a"), (HTTP_OK, true));
        assert_eq!(claim(&token, "studio-b"), (HTTP_OK, false));

        let (status, resp) = process_launch_claim(&[], &[]);
        assert_eq!(status, HTTP_OK);
        let resp: EviLaunchClaimResponse = rmp_serde::from_slice(&resp).unwrap();
        assert!(!resp.ok);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn syncback_respects_rojo_project_across_datamodel() {
        let temp_dir = std::env::temp_dir().join(format!("evi-dm-syncback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(temp_dir.join("src/shared")).unwrap();
        fs::create_dir_all(temp_dir.join("src/workspace")).unwrap();

        fs::write(
            temp_dir.join("default.project.json"),
            r#"{
  "name": "test",
  "tree": {
    "$className": "DataModel",
    "ReplicatedStorage": {
      "Shared": { "$path": "src/shared" }
    },
    "Workspace": {
      "$path": "src/workspace"
    }
  }
}"#,
        )
        .unwrap();
        fs::write(temp_dir.join("src/shared/Greeter.luau"), "return {}\n").unwrap();

        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let session = ServeSession::new(vfs, temp_dir.join("default.project.json")).unwrap();
        let session_id = session.session_id().to_string();

        // Update an existing ModuleScript under ReplicatedStorage.Shared.
        let update_req = EviSyncbackInstanceRequest {
            session_id: session_id.clone(),
            instance_id: None,
            parent_id: None,
            parent_path: vec!["ReplicatedStorage".into(), "Shared".into()],
            name: "Greeter".into(),
            old_name: None,
            class_name: "ModuleScript".into(),
            model_contents: encode_instance(
                InstanceBuilder::new("ModuleScript")
                    .with_name("Greeter")
                    .with_property("Source", Variant::String("return { ok = true }\n".into())),
            ),
        };
        let (status, resp_bytes) = process_syncback_instance(
            &session,
            true,
            &rmp_serde::to_vec_named(&update_req).unwrap(),
        );
        assert_eq!(status, HTTP_OK);
        let resp: EviSyncbackResponse = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(resp.ok);
        assert_eq!(
            fs::read_to_string(temp_dir.join("src/shared/Greeter.luau")).unwrap(),
            "return { ok = true }\n"
        );

        // Add a new Part under Workspace (respecting Rojo's mapped path).
        let add_part_req = EviSyncbackInstanceRequest {
            session_id: session_id.clone(),
            instance_id: None,
            parent_id: None,
            parent_path: vec!["Workspace".into()],
            name: "Floor".into(),
            old_name: None,
            class_name: "Part".into(),
            model_contents: encode_instance(InstanceBuilder::new("Part").with_name("Floor")),
        };
        let (status, resp_bytes) = process_syncback_instance(
            &session,
            true,
            &rmp_serde::to_vec_named(&add_part_req).unwrap(),
        );
        assert_eq!(status, HTTP_OK);
        let resp: EviSyncbackResponse = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(resp.ok);
        assert!(temp_dir.join("src/workspace/Floor.rbxmx").exists());
        let floor_xml = fs::read_to_string(temp_dir.join("src/workspace/Floor.rbxmx")).unwrap();
        assert!(floor_xml.contains("<roblox"));

        // Adding directly under a $className-only service (ReplicatedStorage) is ignored.
        let unmapped_req = EviSyncbackInstanceRequest {
            session_id: session_id.clone(),
            instance_id: None,
            parent_id: None,
            parent_path: vec!["ReplicatedStorage".into()],
            name: "Stray".into(),
            old_name: None,
            class_name: "Folder".into(),
            model_contents: encode_instance(InstanceBuilder::new("Folder").with_name("Stray")),
        };
        let (status, resp_bytes) = process_syncback_instance(
            &session,
            true,
            &rmp_serde::to_vec_named(&unmapped_req).unwrap(),
        );
        assert_eq!(status, HTTP_OK);
        let resp: EviSyncbackResponse = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(!resp.ok);

        // Removing a $path root declared in default.project.json must not delete the directory.
        let remove_root_req = EviRemoveInstanceRequest {
            session_id: session_id.clone(),
            instance_id: None,
            parent_id: None,
            parent_path: vec!["ReplicatedStorage".into()],
            name: "Shared".into(),
        };
        let (status, resp_bytes) = process_syncback_remove(
            &session,
            true,
            &rmp_serde::to_vec_named(&remove_root_req).unwrap(),
        );
        assert_eq!(status, HTTP_OK);
        let resp: EviSyncbackResponse = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(!resp.ok);
        assert!(temp_dir.join("src/shared").is_dir());

        // Existing .rbxmx files keep XML format when updated.
        fs::write(
            temp_dir.join("src/workspace/SpawnPad.rbxmx"),
            r#"<roblox version="4"><Item class="Part" referent="RBX0"><Properties><string name="Name">SpawnPad</string></Properties></Item></roblox>"#,
        )
        .unwrap();
        let vfs_xml = Vfs::new_default().unwrap();
        vfs_xml.set_watch_enabled(false);
        let session_xml =
            ServeSession::new(vfs_xml, temp_dir.join("default.project.json")).unwrap();
        let update_xml_req = EviSyncbackInstanceRequest {
            session_id: session_xml.session_id().to_string(),
            instance_id: None,
            parent_id: None,
            parent_path: vec!["Workspace".into()],
            name: "SpawnPad".into(),
            old_name: None,
            class_name: "Part".into(),
            model_contents: encode_instance(
                InstanceBuilder::new("Part")
                    .with_name("SpawnPad")
                    .with_property("Anchored", Variant::Bool(true)),
            ),
        };
        let (status, resp_bytes) = process_syncback_instance(
            &session_xml,
            true,
            &rmp_serde::to_vec_named(&update_xml_req).unwrap(),
        );
        assert_eq!(status, HTTP_OK);
        let resp: EviSyncbackResponse = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(resp.ok);
        let xml_after = fs::read_to_string(temp_dir.join("src/workspace/SpawnPad.rbxmx")).unwrap();
        assert!(xml_after.contains("<roblox"));
        assert!(xml_after.contains("Anchored"));

        // Renaming Greeter -> Welcome moves src/shared/Greeter.luau to src/shared/Welcome.luau.
        let rename_req = EviSyncbackInstanceRequest {
            session_id: session_id.clone(),
            instance_id: None,
            parent_id: None,
            parent_path: vec!["ReplicatedStorage".into(), "Shared".into()],
            name: "Welcome".into(),
            old_name: Some("Greeter".into()),
            class_name: "ModuleScript".into(),
            model_contents: encode_instance(
                InstanceBuilder::new("ModuleScript")
                    .with_name("Welcome")
                    .with_property(
                        "Source",
                        Variant::String("return { renamed = true }\n".into()),
                    ),
            ),
        };
        let (status, resp_bytes) = process_syncback_instance(
            &session,
            true,
            &rmp_serde::to_vec_named(&rename_req).unwrap(),
        );
        assert_eq!(status, HTTP_OK);
        let resp: EviSyncbackResponse = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(resp.ok);
        assert!(!temp_dir.join("src/shared/Greeter.luau").exists());
        assert_eq!(
            fs::read_to_string(temp_dir.join("src/shared/Welcome.luau")).unwrap(),
            "return { renamed = true }\n"
        );

        // Removing Welcome removes src/shared/Welcome.luau (using a session whose tree reflects the rename).
        let vfs_after = Vfs::new_default().unwrap();
        vfs_after.set_watch_enabled(false);
        let session_after =
            ServeSession::new(vfs_after, temp_dir.join("default.project.json")).unwrap();
        let remove_req = EviRemoveInstanceRequest {
            session_id: session_after.session_id().to_string(),
            instance_id: None,
            parent_id: None,
            parent_path: vec!["ReplicatedStorage".into(), "Shared".into()],
            name: "Welcome".into(),
        };
        let (status, resp_bytes) = process_syncback_remove(
            &session_after,
            true,
            &rmp_serde::to_vec_named(&remove_req).unwrap(),
        );
        assert_eq!(status, HTTP_OK);
        let resp: EviSyncbackResponse = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(resp.ok);
        assert!(!temp_dir.join("src/shared/Welcome.luau").exists());

        let _ = fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn syncback_ignores_synthetic_alias_config_modules() {
        let temp_dir =
            std::env::temp_dir().join(format!("evi-alias-syncback-{}", std::process::id()));
        let _ = fs::remove_dir_all(&temp_dir);
        fs::create_dir_all(temp_dir.join("src/workspace")).unwrap();
        fs::create_dir_all(temp_dir.join("Packages")).unwrap();

        fs::write(
            temp_dir.join("default.project.json"),
            r#"{
  "name": "test",
  "tree": {
    "$className": "DataModel",
    "ReplicatedStorage": {
      "Packages": { "$path": "Packages" }
    },
    "Workspace": {
      "$path": "src/workspace"
    }
  }
}"#,
        )
        .unwrap();
        fs::write(
            temp_dir.join("src/workspace/Main.server.luau"),
            "print(1)\n",
        )
        .unwrap();
        fs::write(temp_dir.join("Packages/Vide.lua"), "return {}\n").unwrap();

        let vfs = Vfs::new_default().unwrap();
        vfs.set_watch_enabled(false);
        let hook = crate::aliases::tree_hook(
            temp_dir.clone(),
            vec![std::path::PathBuf::from("src")],
            Default::default(),
        );
        let session =
            ServeSession::new_with_hook(vfs, temp_dir.join("default.project.json"), Some(hook))
                .unwrap();
        let session_id = session.session_id().to_string();

        // Direct update of synthetic Workspace/.config is ignored.
        let update_cfg = EviSyncbackInstanceRequest {
            session_id: session_id.clone(),
            instance_id: None,
            parent_id: None,
            parent_path: vec!["Workspace".into()],
            name: ".config".into(),
            old_name: None,
            class_name: "ModuleScript".into(),
            model_contents: encode_instance(
                InstanceBuilder::new("ModuleScript")
                    .with_name(".config")
                    .with_property("Source", Variant::String("return {}\n".into())),
            ),
        };
        let (status, resp_bytes) = process_syncback_instance(
            &session,
            true,
            &rmp_serde::to_vec_named(&update_cfg).unwrap(),
        );
        assert_eq!(status, HTTP_OK);
        let resp: EviSyncbackResponse = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(!resp.ok);
        assert!(!temp_dir.join("src/workspace/.config.luau").exists());

        // Direct removal of synthetic Workspace/.config is ignored.
        let remove_cfg = EviRemoveInstanceRequest {
            session_id: session_id.clone(),
            instance_id: None,
            parent_id: None,
            parent_path: vec!["Workspace".into()],
            name: ".config".into(),
        };
        let (status, resp_bytes) = process_syncback_remove(
            &session,
            true,
            &rmp_serde::to_vec_named(&remove_cfg).unwrap(),
        );
        assert_eq!(status, HTTP_OK);
        let resp: EviSyncbackResponse = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(!resp.ok);

        // Syncing back Workspace as a whole must not write synthetic .config to disk.
        let update_ws = EviSyncbackInstanceRequest {
            session_id,
            instance_id: None,
            parent_id: None,
            parent_path: vec![],
            name: "Workspace".into(),
            old_name: None,
            class_name: "Workspace".into(),
            model_contents: encode_instance(
                InstanceBuilder::new("Workspace")
                    .with_name("Workspace")
                    .with_child(
                        InstanceBuilder::new("ModuleScript")
                            .with_name(".config")
                            .with_property("Source", Variant::String("return {}\n".into())),
                    )
                    .with_child(
                        InstanceBuilder::new("Script")
                            .with_name("Main")
                            .with_property("Source", Variant::String("print(2)\n".into())),
                    ),
            ),
        };
        let (status, resp_bytes) = process_syncback_instance(
            &session,
            true,
            &rmp_serde::to_vec_named(&update_ws).unwrap(),
        );
        assert_eq!(status, HTTP_OK);
        let resp: EviSyncbackResponse = rmp_serde::from_slice(&resp_bytes).unwrap();
        assert!(resp.ok);
        assert!(!temp_dir.join("src/workspace/.config.luau").exists());
        assert_eq!(
            fs::read_to_string(temp_dir.join("src/workspace/Main.server.luau")).unwrap(),
            "print(2)\n"
        );

        let _ = fs::remove_dir_all(&temp_dir);
    }
}
