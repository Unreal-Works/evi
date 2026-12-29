//! evi's Studio plugin for Rustudio web. It is the one that Studio gets, except for its
//! WebSocket, which stream.luau stands in for.

use anyhow::{Context, Result, bail};
use rbx_dom_weak::types::Variant;
use rbx_dom_weak::{InstanceBuilder, WeakDom, ustr};

const STREAM: &str = include_str!("stream.luau");
const MODULE: &str = "ApiContext";
const WEBSOCKET: &str = "pcall(HttpService.CreateWebStreamClient, HttpService, \
                         Enum.WebStreamClientType.WebSocket, {";
const REPLACEMENT: &str = "pcall(require(script.Parent.EviStream), {";

pub fn contents() -> Result<Vec<u8>> {
    let plugin = librojo::cli::plugin_contents()?;
    let mut dom = rbx_binary::from_reader(plugin.as_slice())?;
    replace_websocket(&mut dom)?;
    let mut contents = Vec::new();
    let roots = dom.root().children();
    rbx_binary::to_writer(&mut contents, &dom, roots)?;
    Ok(contents)
}

fn replace_websocket(dom: &mut WeakDom) -> Result<()> {
    let module = dom
        .descendants()
        .find(|instance| instance.name == MODULE)
        .context("evi's plugin has no ApiContext")?;
    let (module, parent) = (module.referent(), module.parent());
    let properties = &mut dom.get_by_ref_mut(module).expect("module").properties;
    let Some(Variant::String(source)) = properties.get_mut(&ustr("Source")) else {
        bail!("ApiContext in evi's plugin has no source");
    };
    if source.matches(WEBSOCKET).count() != 1 {
        bail!("ApiContext in evi's plugin doesn't make a WebSocket the way that evi expects");
    }
    *source = source.replace(WEBSOCKET, REPLACEMENT);
    let stream = InstanceBuilder::new("ModuleScript")
        .with_name("EviStream")
        .with_property("Source", STREAM);
    dom.insert(parent, stream);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    /// The source of every script, by its path.
    fn scripts(plugin: &[u8]) -> BTreeMap<String, String> {
        let dom = rbx_binary::from_reader(plugin).expect("plugin");
        let scripts = dom.descendants().filter_map(|instance| {
            let Some(Variant::String(source)) = instance.properties.get(&ustr("Source")) else {
                return None;
            };
            Some((dom.full_path_of(instance.referent(), "/"), source.clone()))
        });
        scripts.collect()
    }

    #[test]
    fn only_the_websocket_is_different() {
        let studio = scripts(&librojo::cli::plugin_contents().expect("plugin"));
        let mut web = scripts(&contents().expect("plugin for the web"));
        assert_eq!(
            studio
                .values()
                .filter(|source| source.contains(WEBSOCKET))
                .count(),
            1
        );
        assert!(!web.values().any(|source| source.contains(WEBSOCKET)));

        let stream = web
            .keys()
            .find(|path| path.ends_with("/EviStream"))
            .cloned();
        assert_eq!(
            web.remove(&stream.expect("EviStream")).as_deref(),
            Some(STREAM)
        );
        for source in web.values_mut() {
            *source = source.replace(REPLACEMENT, WEBSOCKET);
        }
        assert!(web == studio, "other scripts changed too");
    }
}
