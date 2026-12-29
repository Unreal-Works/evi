//! The JSON Schema of evi.toml, with which editors complete and check it. It is
//! kept in docs/src so that the docs publish it. `mise run schema` updates it.

use schemars::generate::SchemaSettings;
use schemars::{Schema, SchemaGenerator, json_schema};
use serde_json::{Map, Value, json};

use crate::config::{EviConfig, SAME_EVERYWHERE};

/// Where the docs publish it.
pub const URL: &str = "https://unreal-works.github.io/evi/evi.schema.json";

/// Every rule of selene.
const LINT_RULES: &[&str] = &[
    "almost_swapped",
    "bad_string_escape",
    "compare_nan",
    "constant_table_comparison",
    "deprecated",
    "divide_by_zero",
    "duplicate_keys",
    "empty_if",
    "empty_loop",
    "global_usage",
    "high_cyclomatic_complexity",
    "if_same_then_else",
    "ifs_same_cond",
    "incorrect_standard_library_use",
    "invalid_lint_filter",
    "manual_table_clone",
    "mismatched_arg_count",
    "mixed_table",
    "multiple_statements",
    "must_use",
    "parenthese_conditions",
    "restricted_module_paths",
    "roblox_incorrect_color3_new_bounds",
    "roblox_incorrect_roact_usage",
    "roblox_manual_fromscale_or_fromoffset",
    "roblox_suspicious_udim2_new",
    "shadowing",
    "suspicious_reverse_loop",
    "type_check_inside_call",
    "unbalanced_assignments",
    "undefined_variable",
    "unscoped_variables",
    "unused_variable",
];

pub fn render() -> String {
    // The TOML extension for VS Code doesn't know newer drafts.
    let mut schema = SchemaSettings::draft07()
        .into_generator()
        .into_root_schema_for::<EviConfig>()
        .to_value();
    schema["$id"] = json!(URL);
    schema["title"] = json!("evi.toml");
    schema["description"] = json!("Settings for evi, the all in one Roblox toolchain.");
    describe_environments(&mut schema);
    tidy(&mut schema);
    schema.sort_all_objects();
    format!("{schema:#}\n")
}

/// An environment has the settings of [rbx], but only those that are different.
fn describe_environments(schema: &mut Value) {
    let definitions = schema["definitions"].as_object_mut().expect("definitions");
    let mut changes = Map::new();
    let mut rbx = definitions["RbxConfig"].clone();
    let properties = rbx["properties"].as_object_mut().expect("properties");
    for setting in SAME_EVERYWHERE.into_iter().chain(["environments"]) {
        properties.remove(setting);
    }
    let mut environment = without_required(&rbx, definitions, &mut changes);
    environment["description"] = json!("A copy of the game, and what is different there.");
    environment["required"] = json!(["universe"]);

    changes.insert("Environment".to_string(), environment);
    definitions.append(&mut changes);
    definitions["RbxConfig"]["properties"]["environments"]["additionalProperties"] =
        json!({ "$ref": "#/definitions/Environment" });
}

/// The same tables with nothing in them required. Lists stay the way they are,
/// because an environment replaces those as a whole.
fn without_required(
    schema: &Value,
    definitions: &Map<String, Value>,
    changes: &mut Map<String, Value>,
) -> Value {
    let mut schema = schema.clone();
    let Some(object) = schema.as_object_mut() else {
        return schema;
    };
    object.remove("required");
    if let Some(Value::String(target)) = object.get_mut("$ref") {
        let name = target.rsplit('/').next().unwrap_or_default().to_string();
        if definitions[&name].get("properties").is_some() {
            let changed = format!("{name}Changes");
            if !changes.contains_key(&changed) {
                let definition = without_required(&definitions[&name], definitions, changes);
                changes.insert(changed.clone(), definition);
            }
            *target = format!("#/definitions/{changed}");
        }
    }
    for key in ["allOf", "anyOf"] {
        if let Some(Value::Array(schemas)) = object.get_mut(key) {
            for schema in schemas {
                *schema = without_required(schema, definitions, changes);
            }
        }
    }
    if let Some(Value::Object(properties)) = object.get_mut("properties") {
        for property in properties.values_mut() {
            *property = without_required(property, definitions, changes);
        }
    }
    if let Some(values) = object.get_mut("additionalProperties") {
        *values = without_required(values, definitions, changes);
    }
    schema
}

/// Fit what serde knows to what someone writing TOML needs.
fn tidy(schema: &mut Value) {
    match schema {
        Value::Array(schemas) => schemas.iter_mut().for_each(tidy),
        Value::Object(object) => {
            // evi ignores most settings that it doesn't know, which hides typos.
            if object.get("properties").is_some_and(Value::is_object) {
                object.entry("additionalProperties").or_insert(json!(false));
            }
            // TOML has no null. Settings are left out instead.
            if let Some(Value::Array(types)) = object.get_mut("type") {
                types.retain(|kind| kind != "null");
                if let [kind] = types.as_slice() {
                    object["type"] = kind.clone();
                }
            }
            if let Some(Value::Array(schemas)) = object.get_mut("anyOf") {
                schemas.retain(|schema| schema["type"] != "null");
                if schemas.len() == 1 {
                    let schemas = object.remove("anyOf").expect("anyOf");
                    object.insert("allOf".to_string(), schemas);
                }
            }
            // The defaults of a section are with its settings already.
            if matches!(object.get("default"), Some(Value::Null | Value::Object(_))) {
                object.remove("default");
            }
            // Doc comments have line breaks that only fit the source.
            if let Some(Value::String(description)) = object.get_mut("description") {
                *description = description.replace('\n', " ");
            }
            object.values_mut().for_each(tidy);
        }
        _ => {}
    }
}

/// What StyLua takes, which has no schema of its own.
pub fn fmt(_: &mut SchemaGenerator) -> Schema {
    json_schema!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "syntax": {
                "description": "The version of Lua to read.",
                "enum": ["All", "Lua51", "Lua52", "Lua53", "Lua54", "Luau", "LuaJIT"],
                "default": "Luau",
            },
            "column_width": {
                "description": "About how long a line can get before it is wrapped.",
                "type": "integer",
                "minimum": 0,
                "default": 120,
            },
            "line_endings": {
                "description": "LF for Unix, CRLF for Windows.",
                "enum": ["Unix", "Windows"],
                "default": "Unix",
            },
            "indent_type": {
                "description": "What to indent with.",
                "enum": ["Tabs", "Spaces"],
                "default": "Tabs",
            },
            "indent_width": {
                "description": "Spaces in one level of indentation. With tabs, how wide one counts.",
                "type": "integer",
                "minimum": 0,
                "default": 4,
            },
            "quote_style": {
                "description": "Quotes around strings. The Auto styles use the other quotes when \
                                that needs fewer escapes.",
                "enum": ["AutoPreferDouble", "AutoPreferSingle", "ForceDouble", "ForceSingle"],
                "default": "AutoPreferDouble",
            },
            "no_call_parentheses": {
                "description": "Use call_parentheses instead.",
                "type": "boolean",
                "default": false,
                "deprecated": true,
            },
            "call_parentheses": {
                "description": "When to keep the parentheses of a call with only a string or a \
                                table. Input leaves them the way they are.",
                "enum": ["Always", "NoSingleString", "NoSingleTable", "None", "Input"],
                "default": "Always",
            },
            "collapse_simple_statement": {
                "description": "Which short functions and ifs go on one line. Input leaves them \
                                the way they are.",
                "enum": ["Never", "Input", "FunctionOnly", "ConditionalOnly", "Always"],
                "default": "Never",
            },
            "block_newline_gaps": {
                "description": "Whether blocks can start and end with empty lines.",
                "enum": ["Never", "Preserve"],
                "default": "Never",
            },
            "sort_requires": {
                "description": "Sorting of requires.",
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "enabled": {
                        "description": "Sort requires that are next to each other by name.",
                        "type": "boolean",
                        "default": false,
                    },
                },
            },
            "space_after_function_names": {
                "description": "Where to put a space between the name of a function and its \
                                parentheses.",
                "enum": ["Never", "Definitions", "Calls", "Always"],
                "default": "Never",
            },
        },
    })
}

/// What selene takes, which has no schema of its own.
pub fn lint(_: &mut SchemaGenerator) -> Schema {
    let rules: Map<String, Value> = LINT_RULES
        .iter()
        .map(|rule| {
            (
                rule.to_string(),
                json!({ "enum": ["allow", "warn", "deny"] }),
            )
        })
        .collect();
    let rules = |description: &str| {
        json!({
            "description": description,
            "type": "object",
            "additionalProperties": false,
            "properties": rules,
        })
    };
    let options = |properties: Value| {
        json!({
            "type": "object",
            "additionalProperties": false,
            "properties": properties,
        })
    };
    let ignore_pattern = |default: Value| {
        json!({
            "description": "A regular expression for names to leave alone.",
            "type": "string",
            "default": default,
        })
    };
    let comments_count = options(json!({
        "comments_count": {
            "description": "Accept it when there is a comment inside.",
            "type": "boolean",
            "default": false,
        },
    }));

    json_schema!({
        "type": "object",
        "additionalProperties": false,
        "properties": {
            "std": {
                "description": "The standard library. \"roblox+mine\" adds the one in mine.yml.",
                "type": "string",
                "default": "roblox",
            },
            "exclude": {
                "description": "Globs of files to leave out.",
                "type": "array",
                "items": { "type": "string" },
                "default": [],
            },
            "rules": rules("What to do about each rule."),
            "lints": rules("Another name for rules. Only one of them can be there."),
            "config": {
                "description": "Options of the rules that have some.",
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "deprecated": options(json!({
                        "allow": {
                            "description": "Deprecated names to accept, such as \"table.getn\".",
                            "type": "array",
                            "items": { "type": "string" },
                            "default": [],
                        },
                    })),
                    "empty_if": comments_count,
                    "empty_loop": comments_count,
                    "global_usage": options(json!({
                        "ignore_pattern": ignore_pattern(Value::Null),
                    })),
                    "high_cyclomatic_complexity": options(json!({
                        "maximum_complexity": {
                            "description": "Most paths through one function.",
                            "type": "integer",
                            "minimum": 0,
                            "maximum": u16::MAX,
                            "default": 40,
                        },
                    })),
                    "multiple_statements": options(json!({
                        "one_line_if": {
                            "description": "Whether an if can be on one line.",
                            "enum": ["allow", "deny", "break-return-only"],
                            "default": "break-return-only",
                        },
                    })),
                    "restricted_module_paths": options(json!({
                        "restricted_paths": {
                            "description": "Paths not to require, each with the message to show.",
                            "type": "object",
                            "additionalProperties": { "type": "string" },
                        },
                    })),
                    "shadowing": options(json!({
                        "ignore_pattern": ignore_pattern(json!("^_")),
                    })),
                    "unscoped_variables": options(json!({
                        "ignore_pattern": ignore_pattern(json!("^_")),
                    })),
                    "unused_variable": options(json!({
                        "allow_unused_self": {
                            "description": "Accept methods that don't use self.",
                            "type": "boolean",
                            "default": true,
                        },
                        "ignore_pattern": ignore_pattern(json!("^_")),
                    })),
                },
            },
            "roblox-std-source": {
                "description": "Not used by evi, which has its own standard library.",
                "enum": ["floating", "pinned"],
                "default": "floating",
            },
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::render_default_toml;
    use crate::tools::{selene, stylua};

    fn schema() -> Value {
        serde_json::from_str(&render()).expect("schema")
    }

    #[test]
    fn the_published_schema_is_up_to_date() {
        let published: Value =
            serde_json::from_str(include_str!("../docs/src/evi.schema.json")).expect("schema");
        assert!(published == schema(), "run `mise run schema`");
    }

    #[test]
    fn new_projects_use_it() {
        let config = render_default_toml("default.project.json");
        assert_eq!(config.lines().next(), Some(&*format!("#:schema {URL}")));
    }

    #[test]
    fn every_setting_has_a_description() {
        fn check(schema: &Value, path: &str) {
            let properties = schema["properties"].as_object();
            for (name, property) in properties.into_iter().flatten() {
                assert!(property["description"].is_string(), "{path}.{name}");
            }
        }
        let schema = schema();
        check(&schema, "evi.toml");
        for (name, definition) in schema["definitions"].as_object().expect("definitions") {
            check(definition, name);
        }
        check(&schema["properties"]["fmt"], "fmt");
        check(&schema["properties"]["lint"], "lint");
    }

    /// What serde lists after a mistake: "expected one of `a`, `b`".
    fn expected<T>(result: anyhow::Result<T>) -> Vec<String> {
        let message = format!("{:#}", result.err().expect("a mistake"));
        let (_, list) = message.split_once("expected ").expect(&message);
        let list = list.lines().next().unwrap_or_default();
        let mut names: Vec<_> = list.split('`').skip(1).step_by(2).map(Into::into).collect();
        names.sort();
        names
    }

    fn sorted<'a>(names: impl Iterator<Item = &'a str>) -> Vec<String> {
        let mut names: Vec<_> = names.map(str::to_string).collect();
        names.sort();
        names
    }

    fn table(setting: &str, value: &str) -> toml::Table {
        toml::from_str(&format!("{setting} = {value}")).expect("table")
    }

    /// Compare a section with what its tool says that it takes.
    fn matches_tool<T>(section: &str, parse: fn(&toml::Table) -> anyhow::Result<T>) {
        let schema = schema();
        let settings = schema["properties"][section]["properties"]
            .as_object()
            .expect("settings");
        let names = settings.keys().map(String::as_str);
        assert_eq!(sorted(names), expected(parse(&table("typo", "1"))));

        for (name, setting) in settings {
            if let Some(values) = setting["enum"].as_array() {
                let values = sorted(values.iter().filter_map(Value::as_str));
                assert_eq!(values, expected(parse(&table(name, "\"typo\""))), "{name}");
            }
            if let Some(default) = setting.get("default") {
                parse(&table(name, &default.to_string())).expect(name);
            }
        }
    }

    #[test]
    fn fmt_is_what_stylua_takes() {
        matches_tool("fmt", stylua::parse_settings);
    }

    #[test]
    fn lint_is_what_selene_takes() {
        matches_tool("lint", selene::parse_settings);
        for rule in LINT_RULES {
            assert!(selene_lib::lint_exists(rule), "{rule}");
            selene::parse_settings(&table(&format!("rules.{rule}"), "\"deny\"")).expect(rule);
        }
    }
}
