//! Puts Jest Roblox and evi's runner into the place under test.
//!
//! Everything here edits the in-memory copy of the place that `evi test`
//! writes to a temporary file, so neither the project nor a normal build ever
//! holds Jest because of it.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use rbx_dom_weak::types::Ref;
use rbx_dom_weak::{InstanceBuilder, WeakDom};
use serde::Serialize;

use crate::diagnostics::{Severity, emit_message};
use crate::testing::coverage;
use crate::testing::place::{self, Place, SourcemapNode};

/// Jest Roblox and its dependencies. vendor/jest-roblox/README.md says how the
/// file is made and where its contents come from.
const BUNDLED: &[u8] = include_bytes!("../../vendor/jest-roblox/jest-roblox.rbxm");

/// The module that tests require, with types for editors and `evi analyze`.
const GLOBALS: &str = include_str!("../../vendor/jest-roblox/JestGlobals.luau");

/// Default location in the DataModel that holds the injected Jest, so tests
/// can `require(ReplicatedStorage.Jest.JestGlobals)`.
pub const DEFAULT_PATH: &[&str] = &["ReplicatedStorage", "Jest"];

pub fn default_path() -> Vec<String> {
    DEFAULT_PATH
        .iter()
        .map(|segment| (*segment).to_string())
        .collect()
}

fn split_target(target: &[String]) -> Result<(&str, &[String], &str)> {
    if target.len() < 2 || target.iter().any(|segment| segment.trim().is_empty()) {
        bail!(
            "test.jest_path must have at least a service and a folder name \
             (for example [\"ReplicatedStorage\", \"Jest\"])"
        );
    }
    let (service, rest) = target.split_first().expect("len >= 2");
    let (folder, parents) = rest.split_last().expect("len >= 1");
    Ok((service.as_str(), parents, folder.as_str()))
}

/// Folder in ServerStorage that hands the runner its inputs.
const SUPPORT: &str = "EviTest";

/// Module in which every Jest package looks up Roblox services.
const SERVICE_LOOKUP: &str = "getDataModelService";

/// Where Jest's color library decides to stay plain.
const COLOR_CHECK: &str = "if _G.NOCOLOR or not environmentSupported() then";

/// Which Jest to test with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// The project's own Jest when the place has one, else the bundled one.
    Auto,
    Bundled,
    /// An instance path below `game`.
    Instance(String),
    /// A model file to put in the place instead of the bundled Jest.
    File(PathBuf),
}

impl Choice {
    pub fn parse(value: Option<&str>) -> Self {
        match value {
            None => Choice::Auto,
            Some("bundled") => Choice::Bundled,
            Some(value) => match value.strip_prefix("game.") {
                Some(path) => Choice::Instance(path.to_string()),
                None => Choice::File(PathBuf::from(value)),
            },
        }
    }
}

/// What the runner needs to know, as JSON in the place.
#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerOptions {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_name_pattern: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_path_pattern: Option<String>,
    pub update_snapshot: bool,
    pub ci: bool,
    /// Seconds after which the runner gives up.
    pub timeout: f32,
    /// Seconds that a script can go without a yield.
    pub script_timeout: f32,
    /// Skip `_Index/`, `node_modules/` and `__snapshots__/` in fast test discovery
    /// when the default Jest config is active.
    pub skip_dependencies: bool,
}

/// What `add_support` prepared in the place.
#[derive(Debug, Clone, Copy)]
pub struct SupportInfo {
    /// True when the project has at least one `jest.config` ModuleScript.
    pub has_custom_configs: bool,
    /// True when `SearchSource` was hooked so workers can filter by shard.
    pub search_source_hooked: bool,
}

/// Make sure the place holds a Jest, and return its `Jest` module.
pub fn install(place: &mut Place, choice: &Choice, target: &[String]) -> Result<Ref> {
    let model = match choice {
        Choice::Instance(path) => {
            let Some(id) = place.find(path) else {
                bail!("test.jest: the place has no game.{path}");
            };
            let class = place.get(id).class;
            if class.as_str() != "ModuleScript" {
                bail!("test.jest: game.{path} is a {class}, not the Jest ModuleScript");
            }
            tracing::debug!(path, "using the configured Jest");
            return Ok(id);
        }
        Choice::Auto => {
            if let Some(id) = find_jest(&place.dom, place.dom.root_ref()) {
                tracing::debug!(path = place.full_name(id), "using the project's Jest");
                return Ok(id);
            }
            bundled()?
        }
        Choice::Bundled => bundled()?,
        Choice::File(path) => place::read_dom(path)
            .with_context(|| format!("test.jest: failed to load {}", path.display()))?,
    };
    inject(place, model, choice, target)
}

fn bundled() -> Result<WeakDom> {
    rbx_binary::from_reader(BUNDLED).context("failed to read the bundled Jest")
}

fn inject(
    place: &mut Place,
    mut model: WeakDom,
    choice: &Choice,
    target: &[String],
) -> Result<Ref> {
    let (service, parents, folder_name) = split_target(target)?;
    let mut parent = place.service(service);
    for segment in parents {
        parent = match place.child(parent, segment) {
            Some(id) => id,
            None => place
                .dom
                .insert(parent, InstanceBuilder::new("Folder").with_name(segment)),
        };
    }
    if place.child(parent, folder_name).is_some() {
        let full = target.join(".");
        bail!(
            "evi test puts Jest at {full}, but the project already has \
             something else there. Rename it, set test.jest_path, or point \
             test.jest at your own Jest"
        );
    }

    // Model files usually hold one container. Its children go directly below
    // the folder, which keeps the path to JestGlobals the same for every Jest.
    let mut container = model.root_ref();
    while let [only] = model
        .get_by_ref(container)
        .map_or(&[][..], |i| i.children())
    {
        let instance = model.get_by_ref(*only).expect("child belongs to the model");
        if place::is_script_class(instance.class.as_str()) {
            break;
        }
        container = *only;
    }
    let children = model
        .get_by_ref(container)
        .map(|instance| instance.children().to_vec())
        .unwrap_or_default();
    let folder = place.dom.insert(
        parent,
        InstanceBuilder::new("Folder").with_name(folder_name),
    );
    for child in children {
        model.transfer(child, &mut place.dom, folder);
    }

    let Some(jest) = find_jest(&place.dom, folder) else {
        let origin = match choice {
            Choice::File(path) => path.display().to_string(),
            _ => "the bundled model".to_string(),
        };
        bail!("test.jest: {origin} has no Jest ModuleScript next to its packages");
    };
    Ok(jest)
}

/// Find the `Jest` package below `root`, preferring the shallowest one: with
/// Wally that is the alias in Packages rather than the package in `_Index`.
fn find_jest(dom: &WeakDom, root: Ref) -> Option<Ref> {
    let mut level = vec![root];
    while !level.is_empty() {
        let mut next = Vec::new();
        for id in level {
            let Some(instance) = dom.get_by_ref(id) else {
                continue;
            };
            if is_jest(dom, id) {
                return Some(id);
            }
            next.extend_from_slice(instance.children());
        }
        level = next;
    }
    None
}

/// Any module can be called `Jest`, so also look for what surrounds the real
/// one: its sibling packages, or for a Wally alias the `_Index` it points to.
fn is_jest(dom: &WeakDom, id: Ref) -> bool {
    let instance = dom.get_by_ref(id).expect("instance belongs to the place");
    if instance.class.as_str() != "ModuleScript" || !instance.name.eq_ignore_ascii_case("jest") {
        return false;
    }
    let has_sibling = dom.get_by_ref(instance.parent()).is_some_and(|parent| {
        parent.children().iter().any(|sibling| {
            dom.get_by_ref(*sibling)
                .is_some_and(|sibling| matches!(sibling.name.as_str(), "JestCore" | "jest-core"))
        })
    });
    has_sibling || place::source(instance).contains("_Index")
}

/// Add the runner's inputs: its options, the chosen Jest, the projects to run
/// and the source file of every script. Also patches Jest and optionally
/// disables game scripts and enables ANSI colors in a single pass over the DOM.
pub fn add_support(
    place: &mut Place,
    jest: Ref,
    options: &mut RunnerOptions,
    disable_game_scripts: bool,
    enable_color_output: bool,
) -> Result<SupportInfo> {
    let configs: Vec<Ref> = place
        .files()
        .filter(|(path, _)| !is_dependency(path))
        .map(|(_, id)| id)
        .filter(|id| {
            let instance = place.get(*id);
            instance.name == "jest.config" && instance.class.as_str() == "ModuleScript"
        })
        .collect();
    let has_custom_configs = !configs.is_empty();
    options.skip_dependencies = !has_custom_configs;

    let files: Vec<(String, Ref)> = place
        .files()
        .map(|(path, id)| (path.to_string(), id))
        .collect();
    let file_ids: HashSet<Ref> = files.iter().map(|(_, id)| *id).collect();

    let patch = patch_place_dom(place, &file_ids, disable_game_scripts, enable_color_output);
    if patch.service_lookups == 0 {
        emit_message(
            Severity::Warning,
            format!(
                "this Jest has no {SERVICE_LOOKUP} module, so it can't report file paths or write snapshots"
            ),
        );
    }

    let server_storage = place.service("ServerStorage");
    let reference = |name: &str, target: Ref| {
        InstanceBuilder::new("ObjectValue")
            .with_name(name)
            .with_property("Value", target)
    };
    let mut projects = InstanceBuilder::new("Folder").with_name("Projects");
    if configs.is_empty() {
        projects = projects.with_child(
            InstanceBuilder::new("ModuleScript")
                .with_name("jest.config")
                .with_property("Source", DEFAULT_CONFIG),
        );
    } else {
        projects = projects.with_children(configs.iter().map(|id| reference("Project", *id)));
    }
    let mut support = InstanceBuilder::new("Folder")
        .with_name(SUPPORT)
        .with_child(
            InstanceBuilder::new("StringValue")
                .with_name("Options")
                .with_property("Value", serde_json::to_string(options)?),
        )
        .with_child(reference("Jest", jest))
        .with_child(projects)
        .with_child(
            InstanceBuilder::new("Folder")
                .with_name("Files")
                .with_children(files.iter().map(|(path, id)| reference(path, *id))),
        );
    if !patch.extra_modules.is_empty() {
        support = support.with_child(
            InstanceBuilder::new("Folder")
                .with_name("ExtraModules")
                .with_children(
                    patch
                        .extra_modules
                        .iter()
                        .map(|id| reference("Module", *id)),
                ),
        );
    }
    place.dom.insert(server_storage, support);

    // Jest compiles every module it loads itself, to give it a fresh copy per
    // test file with mocks in place.
    let server_script_service = place.service("ServerScriptService");
    place.set_property(server_script_service, "LoadStringEnabled", true);
    Ok(SupportInfo {
        has_custom_configs,
        search_source_hooked: patch.search_source_hooked,
    })
}

struct PatchSummary {
    service_lookups: usize,
    search_source_hooked: bool,
    extra_modules: Vec<Ref>,
}

/// Apply all place and Jest patches in one traversal over the DOM.
fn patch_place_dom(
    place: &mut Place,
    file_ids: &HashSet<Ref>,
    disable_game_scripts: bool,
    enable_color_output: bool,
) -> PatchSummary {
    let mut service_lookups = 0;
    let mut search_source_hooked = false;
    let mut scripts_to_disable: Vec<Ref> = Vec::new();
    let mut source_updates: Vec<(Ref, String)> = Vec::new();
    let mut extra_modules: Vec<Ref> = Vec::new();

    for instance in place.dom.descendants() {
        let id = instance.referent();
        match instance.class.as_str() {
            "Script" | "LocalScript" => {
                if disable_game_scripts {
                    scripts_to_disable.push(id);
                }
            }
            "ModuleScript" => {
                let source = place::source(instance);
                let name = instance.name.as_str();

                if !file_ids.contains(&id)
                    && name != "JestGlobals"
                    && !is_package_instance(place, id)
                {
                    extra_modules.push(id);
                }

                if name == SERVICE_LOOKUP {
                    service_lookups += 1;
                    source_updates.push((id, wrap_service_lookup(source)));
                } else if name == "runTest" && source.contains("function runTestInternal(") {
                    source_updates.push((id, patch_run_test(source)));
                } else if name == "utils" && source.contains("exports.callAsyncCircusFn = ") {
                    source_updates.push((id, wrap_call_async_circus(source)));
                } else if name == "SearchSource" && source.contains("local function getAllFiles(") {
                    let (patched, hooked) = patch_search_source(source);
                    search_source_hooked |= hooked;
                    source_updates.push((id, patched));
                } else if source.contains("function Runtime_private:requireInternalModule") {
                    source_updates.push((id, wrap_jest_runtime(source)));
                } else if source.contains("function resolveInstancePath(") {
                    source_updates.push((id, wrap_resolve_instance_path(source)));
                } else if enable_color_output
                    && source.contains(COLOR_CHECK)
                    && source.contains("ansiStyles")
                {
                    source_updates.push((id, source.replace(COLOR_CHECK, "if _G.NOCOLOR then")));
                }
            }
            _ => {}
        }
    }

    for id in scripts_to_disable {
        place.set_property(id, "Disabled", true);
    }
    for (id, source) in source_updates {
        place.set_property(id, "Source", source);
    }

    PatchSummary {
        service_lookups,
        search_source_hooked,
        extra_modules,
    }
}

/// Whether an instance lives under an `_Index` or `node_modules` folder.
fn is_package_instance(place: &Place, mut id: Ref) -> bool {
    let root = place.dom.root_ref();
    while id != root && id.is_some() {
        let instance = place.get(id);
        if matches!(instance.name.as_str(), "_Index" | "node_modules") {
            return true;
        }
        id = instance.parent();
    }
    false
}

/// Used when the project has no `jest.config` of its own. The rest is Jest's
/// defaults: `*.spec` and `*.test` modules, and anything in `__tests__`.
const DEFAULT_CONFIG: &str = "\
return {
\trootDir = game,
\ttestPathIgnorePatterns = { \"_Index/\", \"node_modules/\", \"__snapshots__/\" },
}
";

/// Whether a file belongs to an installed package rather than the project.
pub fn is_dependency(path: &str) -> bool {
    path.split('/')
        .any(|segment| matches!(segment, "_Index" | "node_modules"))
}

fn wrap_service_lookup(original: &str) -> String {
    format!(
        "local lookup = (function()\n{original}\nend)()\n\
         return function(service: string)\n\
         \tlocal hosted = _G.__EVI_TEST_SERVICES\n\
         \treturn hosted and hosted[service] or lookup(service)\n\
         end\n"
    )
}

fn patch_run_test(source: &str) -> String {
    // Jest Roblox adds a task.delay(0) at the end of every test file so log
    // messages flush before reporters print. evi runs with reporters disabled
    // and reads the full Output after EndTest, so skipping that frame wait
    // removes one full engine frame per test file.
    const DELAY_BLOCK: &str = "task.delay(0, function()\n\t\t\t\t\tresolve(result)\n\t\t\t\tend)";
    let patched = source.replace(DELAY_BLOCK, "resolve(result)");
    format!(
        "local runTest = (function() {patched}\nend)()\n\
         return _G.__EVI_TEST_WRAPPERS.runTest(runTest)\n"
    )
}

fn wrap_call_async_circus(source: &str) -> String {
    format!(
        "local utils = (function() {source}\nend)()\n\
         utils.callAsyncCircusFn = \
         _G.__EVI_TEST_WRAPPERS.callAsyncCircusFn(utils.callAsyncCircusFn)\n\
         return utils\n"
    )
}

/// Bypass `game:GetDescendants()` in SearchSource, precompile
/// `testPathIgnorePatterns` regexes once instead of on every file, and
/// short-circuit non-matching paths before running remaining matchers.
fn patch_search_source(source: &str) -> (String, bool) {
    const GET_DESCENDANTS: &str = "local descendants = context.config.rootDir:GetDescendants()";
    const FAST_FILES: &str = "local fast = _G.__EVI_TEST_SEARCH_FILES\n\
         \tif fast then\n\
         \t\treturn fast(context)\n\
         \tend\n\
         \tlocal descendants = context.config.rootDir:GetDescendants()";

    const IGNORE_ORIGINAL: &str = "\tif #config.testPathIgnorePatterns > 0 then\n\
         \t\ttable.insert(self._testPathCases, {\n\
         \t\t\tisMatch = function(path)\n\
         \t\t\t\tfor _, p in config.testPathIgnorePatterns do\n\
         \t\t\t\t\tif RegExp(p):test(path) then\n\
         \t\t\t\t\t\treturn false\n\
         \t\t\t\t\tend\n\
         \t\t\t\tend\n\
         \t\t\t\treturn true\n\
         \t\t\tend,\n\
         \t\t\tstat = \"testPathIgnorePatterns\",\n\
         \t\t})\n\
         \tend";
    const IGNORE_PRECOMPILED: &str = "\tif #config.testPathIgnorePatterns > 0 then\n\
         \t\tlocal ignoreRegexes = {}\n\
         \t\tfor _, p in config.testPathIgnorePatterns do\n\
         \t\t\ttable.insert(ignoreRegexes, RegExp(p))\n\
         \t\tend\n\
         \t\ttable.insert(self._testPathCases, {\n\
         \t\t\tisMatch = function(path)\n\
         \t\t\t\tfor _, r in ignoreRegexes do\n\
         \t\t\t\t\tr.lastIndex = 0\n\
         \t\t\t\t\tif r:test(path) then\n\
         \t\t\t\t\t\treturn false\n\
         \t\t\t\t\tend\n\
         \t\t\t\tend\n\
         \t\t\t\treturn true\n\
         \t\t\tend,\n\
         \t\t\tstat = \"testPathIgnorePatterns\",\n\
         \t\t})\n\
         \tend";

    const FILTER_ELSE: &str = "\t\t\telse\n\t\t\t\tfilterResult = false\n\t\t\tend";
    const FILTER_BREAK: &str = "\t\t\telse\n\t\t\t\tfilterResult = false\n\t\t\t\tbreak\n\t\t\tend";

    let hooked = source.contains(GET_DESCENDANTS);
    let patched = source
        .replacen(GET_DESCENDANTS, FAST_FILES, 1)
        .replacen(IGNORE_ORIGINAL, IGNORE_PRECOMPILED, 1)
        .replacen(FILTER_ELSE, FILTER_BREAK, 1);
    (patched, hooked)
}

/// Share stateless internal Jest packages via native `require` instead of
/// recompiling and re-executing them through `loadstring` and `setfenv` for
/// every test file. Stateful packages (JestCircus, Expect, JestSnapshot,
/// JestGlobals) stay isolated per file.
fn wrap_jest_runtime(source: &str) -> String {
    format!(
        "local Runtime = (function()\n{source}\nend)()\n\
         {RUNTIME_INTERNAL_WRAPPER}"
    )
}

const RUNTIME_INTERNAL_WRAPPER: &str = r#"
local originalRequireInternal = Runtime.requireInternalModule
if type(originalRequireInternal) == "function" then
	local jestRoot: Instance? = script.Parent
	if jestRoot and jestRoot.Parent and jestRoot.Parent.Name == "_Index" then
		jestRoot = jestRoot.Parent
	end
	local function isIsolatedName(name: string): boolean
		local lower = string.lower(name)
		return string.find(lower, "expect", 1, true) ~= nil
			or string.find(lower, "circus", 1, true) ~= nil
			or string.find(lower, "snapshot", 1, true) ~= nil
			or string.find(lower, "jestglobals", 1, true) ~= nil
			or string.find(lower, "jest-globals", 1, true) ~= nil
	end
	local function canShareInternal(target: Instance): boolean
		if not jestRoot then
			return false
		end
		local current: Instance? = target
		while current and current ~= jestRoot do
			if isIsolatedName(current.Name) then
				return false
			end
			current = current.Parent
		end
		return current == jestRoot
	end
	function Runtime:requireInternalModule(from, to)
		local target = if to == nil then from else to
		if typeof(target) == "Instance" and canShareInternal(target) then
			return (require :: any)(target)
		end
		return originalRequireInternal(self, from, to)
	end
end
return Runtime
"#;

fn wrap_resolve_instance_path(source: &str) -> String {
    format!(
        "local original = (function()\n{source}\nend)()\n\
         {RESOLVE_ALIASES_WRAPPER}"
    )
}

/// Jest asks two services for file paths and file writes that only Roblox's own
/// tools can use. Let the runner answer for them, as jest-roblox-cli does.
#[cfg(test)]
fn hook_service_lookup(place: &mut Place) -> usize {
    let lookups: Vec<(Ref, String)> = place
        .dom
        .descendants()
        .filter(|instance| {
            instance.class.as_str() == "ModuleScript" && instance.name == SERVICE_LOOKUP
        })
        .map(|instance| (instance.referent(), place::source(instance).to_string()))
        .collect();
    for (id, original) in &lookups {
        place.set_property(*id, "Source", wrap_service_lookup(original));
    }
    lookups.len()
}

/// Teach Jest's sandboxed string require resolver to read `.config`
/// ModuleScripts when `ScriptService:ResolveModulePath` is not available.
#[cfg(test)]
fn hook_resolve_instance_path(place: &mut Place) -> usize {
    let modules: Vec<(Ref, String)> = place
        .dom
        .descendants()
        .filter(|instance| instance.class.as_str() == "ModuleScript")
        .filter_map(|instance| {
            let source = place::source(instance);
            if !source.contains("function resolveInstancePath(") {
                return None;
            }
            Some((instance.referent(), wrap_resolve_instance_path(source)))
        })
        .collect();
    for (id, source) in &modules {
        place.set_property(*id, "Source", source.clone());
    }
    modules.len()
}

const RESOLVE_ALIASES_WRAPPER: &str = r#"
local configCache: { [ModuleScript]: { [string]: string } } = {}

local function readAliases(configModule: ModuleScript): { [string]: string }
	local cached = configCache[configModule]
	if cached then
		return cached
	end
	local aliases: { [string]: string } = {}
	-- Roblox forbids requiring `.config` ModuleScripts directly, so evaluate
	-- the module source with loadstring (already enabled for Jest).
	local ok, data = false, nil
	local load = loadstring
	if load then
		local compiled, fn = pcall(load, configModule.Source)
		if compiled and type(fn) == "function" then
			ok, data = pcall(fn)
		end
	end
	if ok and type(data) == "table" and type(data.luau) == "table" and type(data.luau.aliases) == "table" then
		for key, value in data.luau.aliases do
			if type(key) == "string" and type(value) == "string" then
				aliases[string.lower(key)] = value
			end
		end
	end
	configCache[configModule] = aliases
	return aliases
end

local function resolveWithAliases(
	relativeTo: Instance,
	instancePath: string,
	visited: { [string]: boolean }?
): Instance?
	local normalized = string.gsub(instancePath, "\\", "/")
	if string.sub(normalized, 1, 1) ~= "@" then
		return original(relativeTo, instancePath)
	end

	local slash = string.find(normalized, "/", 2, true)
	local aliasName = if slash then string.sub(normalized, 2, slash - 1) else string.sub(normalized, 2)
	local remainder = if slash then string.sub(normalized, slash + 1) else ""
	local aliasLower = string.lower(aliasName)

	if aliasLower == "game" or aliasLower == "self" or aliasLower == "std" or aliasLower == "rbx" then
		return original(relativeTo, instancePath)
	end

	local container: Instance? = relativeTo.Parent
	while container do
		local cfg = container:FindFirstChild(".config")
		if cfg and cfg:IsA("ModuleScript") then
			local aliases = readAliases(cfg)
			local target = aliases[aliasLower]
			if target then
				local seen = visited or {}
				if seen[aliasLower] then
					error(`cyclic require alias "@{aliasName}"`)
				end
				seen[aliasLower] = true

				local targetNorm = string.gsub(target, "\\", "/")
				local base: Instance?
				if string.sub(targetNorm, 1, 1) == "@" then
					base = resolveWithAliases(cfg, targetNorm, seen)
				elseif targetNorm == "." or targetNorm == "./" then
					base = container
				else
					base = original(cfg, targetNorm)
				end

				seen[aliasLower] = nil
				if not base then
					return nil
				end
				if remainder == "" then
					return base
				end
				return original(base, "@self/" .. remainder)
			end
		end
		container = container.Parent
	end

	return original(relativeTo, instancePath)
end

return function(relativeTo: Instance, instancePath: string): Instance?
	return resolveWithAliases(relativeTo, instancePath, nil)
end
"#;

/// Whether `choice` names something Rojo has to build into a model first.
pub fn needs_build(path: &Path) -> bool {
    path.is_dir()
        || path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".project.json"))
}

/// Tell luau-lsp about the bundled Jest.
///
/// Tests require it from the configured path, which only exists while evi runs
/// them, so analysis would otherwise report every one of those requires.
/// Projects without tests, or with a Jest of their own, are left alone.
pub fn add_to_sourcemap(path: &Path, target: &[String]) -> Result<()> {
    let mut root = SourcemapNode::read(path)?;
    if !describe_jest(&mut root, &types_path(), target)? {
        return Ok(());
    }
    write_types()?;
    fs::write(path, serde_json::to_string(&root)?)
        .with_context(|| format!("failed to write {}", path.display()))
}

fn describe_jest(root: &mut SourcemapNode, types: &Path, target: &[String]) -> Result<bool> {
    let (service, parents, folder_name) = split_target(target)?;
    let has_tests = root.any(&|node| {
        node.class_name == "ModuleScript"
            && node.file_paths.iter().any(|path| {
                let path = path.to_string_lossy().replace('\\', "/");
                coverage::is_test(&path) && !is_dependency(&path)
            })
    });
    let has_jest = root.any(&|node| node.name.eq_ignore_ascii_case("jest"));
    if root.class_name != "DataModel" || !has_tests || has_jest {
        return Ok(false);
    }

    let service_index = root
        .children
        .iter()
        .position(|child| child.class_name == service)
        .unwrap_or_else(|| {
            root.children.push(SourcemapNode {
                name: service.to_string(),
                class_name: service.to_string(),
                ..SourcemapNode::default()
            });
            root.children.len() - 1
        });
    let mut current = &mut root.children[service_index];
    for segment in parents {
        let next_index = current
            .children
            .iter()
            .position(|child| child.name == *segment)
            .unwrap_or_else(|| {
                current.children.push(SourcemapNode {
                    name: segment.to_string(),
                    class_name: "Folder".to_string(),
                    ..SourcemapNode::default()
                });
                current.children.len() - 1
            });
        current = &mut current.children[next_index];
    }
    if current
        .children
        .iter()
        .any(|child| child.name == folder_name)
    {
        return Ok(false);
    }
    current.children.push(SourcemapNode {
        name: folder_name.to_string(),
        class_name: "Folder".to_string(),
        children: vec![SourcemapNode {
            name: "JestGlobals".to_string(),
            class_name: "ModuleScript".to_string(),
            file_paths: vec![types.to_path_buf()],
            ..SourcemapNode::default()
        }],
        ..SourcemapNode::default()
    });
    Ok(true)
}

fn types_path() -> PathBuf {
    std::env::temp_dir()
        .join("evi-jest-types")
        .join("JestGlobals.luau")
}

fn write_types() -> Result<()> {
    let path = types_path();
    if fs::read(&path).is_ok_and(|current| current == GLOBALS.as_bytes()) {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("failed to create {}", parent.display()))?;
    }
    fs::write(&path, GLOBALS).with_context(|| format!("failed to write {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(name: &str, source: &str) -> InstanceBuilder {
        InstanceBuilder::new("ModuleScript")
            .with_name(name)
            .with_property("Source", source)
    }

    fn place(children: Vec<InstanceBuilder>) -> Place {
        let dom = WeakDom::new(
            InstanceBuilder::new("DataModel").with_child(
                InstanceBuilder::new("ReplicatedStorage")
                    .with_name("ReplicatedStorage")
                    .with_children(children),
            ),
        );
        Place::from_dom(dom)
    }

    #[test]
    fn choice_reads_the_three_kinds_of_override() {
        assert_eq!(Choice::parse(None), Choice::Auto);
        assert_eq!(Choice::parse(Some("bundled")), Choice::Bundled);
        assert_eq!(
            Choice::parse(Some("game.ReplicatedStorage.DevPackages.Jest")),
            Choice::Instance("ReplicatedStorage.DevPackages.Jest".to_string())
        );
        assert_eq!(
            Choice::parse(Some("vendor/jest.rbxm")),
            Choice::File(PathBuf::from("vendor/jest.rbxm"))
        );
    }

    #[test]
    fn bundled_jest_is_used_when_the_place_has_none() {
        // A module that merely shares the name doesn't count as Jest.
        let mut place = place(vec![
            InstanceBuilder::new("Folder")
                .with_name("Shared")
                .with_child(module("Jest", "return 'a joke'")),
        ]);
        let jest = install(&mut place, &Choice::Auto, &default_path()).expect("install");
        assert_eq!(place.full_name(jest), "ReplicatedStorage.Jest._Index.Jest");
        assert!(place.find("ReplicatedStorage.Jest.JestGlobals").is_some());
        assert!(hook_service_lookup(&mut place) > 0);
    }

    #[test]
    fn bundled_jest_can_be_injected_into_a_custom_path() {
        let mut place = place(vec![
            InstanceBuilder::new("Folder").with_name("DevPackages"),
        ]);
        let target = vec![
            "ReplicatedStorage".to_string(),
            "DevPackages".to_string(),
            "Jest".to_string(),
        ];
        let jest = install(&mut place, &Choice::Bundled, &target).expect("install");
        assert_eq!(
            place.full_name(jest),
            "ReplicatedStorage.DevPackages.Jest._Index.Jest"
        );
        assert!(
            place
                .find("ReplicatedStorage.DevPackages.Jest.JestGlobals")
                .is_some()
        );

        let nested = vec![
            "ServerStorage".to_string(),
            "Testing".to_string(),
            "Vendor".to_string(),
            "Jest".to_string(),
        ];
        let jest = install(&mut place, &Choice::Bundled, &nested).expect("install");
        assert_eq!(
            place.full_name(jest),
            "ServerStorage.Testing.Vendor.Jest._Index.Jest"
        );
        assert!(
            place
                .find("ServerStorage.Testing.Vendor.Jest.JestGlobals")
                .is_some()
        );
    }

    #[test]
    fn invalid_jest_path_is_rejected() {
        let mut place = place(vec![]);
        let err = install(
            &mut place,
            &Choice::Bundled,
            &["ReplicatedStorage".to_string()],
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("test.jest_path"), "{err}");

        let err = install(
            &mut place,
            &Choice::Bundled,
            &["ReplicatedStorage".to_string(), "".to_string()],
        )
        .unwrap_err()
        .to_string();
        assert!(err.contains("test.jest_path"), "{err}");
    }

    #[test]
    fn a_wally_jest_wins_over_the_bundled_one() {
        let packages = || {
            InstanceBuilder::new("Folder")
                .with_name("DevPackages")
                .with_child(
                    InstanceBuilder::new("Folder")
                        .with_name("_Index")
                        .with_child(
                            InstanceBuilder::new("Folder")
                                .with_name("roblox_jest@3.10.0")
                                .with_child(module("jest", ""))
                                .with_child(module("JestCore", "")),
                        ),
                )
                .with_child(module(
                    "Jest",
                    "return require(script.Parent._Index[\"roblox_jest@3.10.0\"][\"jest\"])",
                ))
        };
        let mut own = place(vec![packages()]);
        let jest = install(&mut own, &Choice::Auto, &default_path()).expect("install");
        assert_eq!(own.full_name(jest), "ReplicatedStorage.DevPackages.Jest");
        assert!(own.find("ReplicatedStorage.Jest").is_none());

        let mut forced = place(vec![packages()]);
        let jest = install(&mut forced, &Choice::Bundled, &default_path()).expect("install");
        assert_eq!(forced.full_name(jest), "ReplicatedStorage.Jest._Index.Jest");
    }

    #[test]
    fn sourcemap_gets_jest_only_for_tests_that_need_it() {
        let sourcemap = |file: &str, sibling: &str| -> SourcemapNode {
            serde_json::from_value(serde_json::json!({
                "name": "game", "className": "DataModel", "children": [
                    { "name": "ReplicatedStorage", "className": "ReplicatedStorage", "children": [
                        { "name": "a", "className": "ModuleScript", "filePaths": [file] },
                        { "name": sibling, "className": "Folder" },
                    ] },
                ],
            }))
            .expect("sourcemap")
        };
        let types = Path::new("/types/JestGlobals.luau");
        let default = default_path();

        let mut tested = sourcemap("src/a.spec.luau", "Shared");
        assert!(describe_jest(&mut tested, types, &default).expect("describe"));
        let jest = &tested.children[0].children[2];
        assert_eq!(jest.name, "Jest");
        assert_eq!(jest.children[0].file_paths, [types]);

        let mut nested = sourcemap("src/a.spec.luau", "Shared");
        let custom = vec![
            "ReplicatedStorage".to_string(),
            "Shared".to_string(),
            "Testing".to_string(),
            "Jest".to_string(),
        ];
        assert!(describe_jest(&mut nested, types, &custom).expect("describe"));
        let shared = &nested.children[0].children[1];
        assert_eq!(shared.name, "Shared");
        assert_eq!(shared.children[0].name, "Testing");
        assert_eq!(shared.children[0].children[0].name, "Jest");
        assert_eq!(
            shared.children[0].children[0].children[0].file_paths,
            [types]
        );

        assert!(
            !describe_jest(&mut sourcemap("src/a.luau", "Shared"), types, &default)
                .expect("describe")
        );
        assert!(
            !describe_jest(&mut sourcemap("src/a.spec.luau", "Jest"), types, &default)
                .expect("describe")
        );
        let mut package = sourcemap("Packages/_Index/x/a.spec.luau", "Shared");
        assert!(!describe_jest(&mut package, types, &default).expect("describe"));
    }

    #[test]
    fn configured_instance_has_to_be_a_module() {
        let mut place = place(vec![InstanceBuilder::new("Folder").with_name("Jest")]);
        let default = default_path();
        let missing = Choice::Instance("ReplicatedStorage.Nope".to_string());
        let err = install(&mut place, &missing, &default)
            .unwrap_err()
            .to_string();
        assert!(err.contains("no game.ReplicatedStorage.Nope"), "{err}");
        let folder = Choice::Instance("ReplicatedStorage.Jest".to_string());
        let err = install(&mut place, &folder, &default)
            .unwrap_err()
            .to_string();
        assert!(err.contains("is a Folder"), "{err}");
        let err = install(&mut place, &Choice::Auto, &default)
            .unwrap_err()
            .to_string();
        assert!(err.contains("already has"), "{err}");
    }

    #[test]
    fn hooks_resolve_instance_path_in_bundled_jest() {
        let mut place = place(Vec::new());
        let default = default_path();
        install(&mut place, &Choice::Bundled, &default).expect("install bundled jest");
        assert_eq!(hook_resolve_instance_path(&mut place), 1);
    }

    #[test]
    fn bundled_jest_gets_all_performance_patches() {
        let mut place = place(Vec::new());
        let default = default_path();
        let jest = install(&mut place, &Choice::Bundled, &default).expect("install bundled jest");
        let mut options = RunnerOptions::default();
        let info = add_support(&mut place, jest, &mut options, true, true).expect("add support");
        assert!(!info.has_custom_configs);
        assert!(info.search_source_hooked);
        assert!(options.skip_dependencies);

        let search_source = place
            .find("ReplicatedStorage.Jest._Index.JestCore.SearchSource")
            .expect("SearchSource");
        let ss = place::source(place.get(search_source));
        assert!(ss.contains("__EVI_TEST_SEARCH_FILES"));
        assert!(ss.contains("local ignoreRegexes = {}"));
        assert!(ss.contains("filterResult = false\n\t\t\t\tbreak"));

        let run_test = place
            .find("ReplicatedStorage.Jest._Index.JestRunner.runTest")
            .expect("runTest");
        let rt = place::source(place.get(run_test));
        assert!(!rt.contains("task.delay(0, function()"));
        assert!(rt.contains("__EVI_TEST_WRAPPERS.runTest"));

        let runtime = place
            .find("ReplicatedStorage.Jest._Index.JestRuntime")
            .expect("JestRuntime");
        assert!(place::source(place.get(runtime)).contains("originalRequireInternal"));
    }
}
