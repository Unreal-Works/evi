//! Makes the types of installed packages available to the code that requires them.
//!
//! What a game requires is not the package but a link that Wally writes, such as
//! `return require(script.Parent._Index["centau_vide@0.4.1"]["vide"])`. Luau passes
//! the value of a module on this way, but none of its types, so every exported type
//! is exported once more from the link.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use full_moon::LuaVersion;
use full_moon::ast::luau::{GenericDeclaration, GenericParameterInfo, TypeInfo};
use full_moon::ast::{Ast, Parameter, Stmt};
use full_moon::node::Node;
use full_moon::visitors::Visitor;
use librojo::memofs::Vfs;
use librojo::{InstanceContext, snapshot_from_vfs};

/// Where Wally installs packages, by realm.
const PACKAGE_DIRS: [&str; 3] = ["Packages", "ServerPackages", "DevPackages"];

/// Add the types of every installed package to the links that lead to it.
///
/// A package that evi can't read keeps its plain links. It still works, so that is
/// only worth a warning.
pub fn export(project_path: &Path) -> Result<()> {
    let vfs = Vfs::new_default()?;
    vfs.set_watch_enabled(false);
    let mut packages: HashMap<PathBuf, Vec<String>> = HashMap::new();
    for link in find_links(project_path)? {
        let source = fs::read_to_string(&link)
            .with_context(|| format!("failed to read {}", link.display()))?;
        let Some(target) = Target::parse(&source) else {
            continue;
        };
        let Some(package) = target.find(project_path, &link) else {
            continue;
        };
        let types = packages.entry(package).or_insert_with_key(|package| {
            package_types(&vfs, package).unwrap_or_else(|err| {
                tracing::warn!("the types of {} are not available: {err:#}", target.index);
                Vec::new()
            })
        });
        if !types.is_empty() {
            fs::write(&link, typed_link(target.require, types))
                .with_context(|| format!("failed to write {}", link.display()))?;
        }
    }
    Ok(())
}

/// The links of the project, and those that packages have to each other.
fn find_links(project_path: &Path) -> Result<Vec<PathBuf>> {
    let mut links = Vec::new();
    for dir in PACKAGE_DIRS.map(|dir| project_path.join(dir)) {
        let (_, files) = list(&dir)?;
        links.extend(files);
        let (packages, _) = list(&dir.join("_Index"))?;
        for package in packages {
            links.extend(list(&package)?.1);
        }
    }
    links.retain(|path| path.extension().is_some_and(|extension| extension == "lua"));
    Ok(links)
}

/// The folders and the files in a folder, which doesn't have to exist.
fn list(dir: &Path) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    if !dir.is_dir() {
        return Ok(Default::default());
    }
    let mut paths = fs::read_dir(dir)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<std::io::Result<Vec<_>>>()
        })
        .with_context(|| format!("failed to read {}", dir.display()))?;
    paths.sort();
    Ok(paths.into_iter().partition(|path| path.is_dir()))
}

/// What a link requires.
struct Target<'a> {
    /// The whole `require(...)`.
    require: &'a str,
    /// The folder in `_Index`, such as `centau_vide@0.4.1`.
    index: &'a str,
    /// The package in that folder, such as `vide`.
    name: &'a str,
}

impl<'a> Target<'a> {
    /// `None` for anything other than a link as Wally writes it, which includes one
    /// that already has types.
    fn parse(link: &'a str) -> Option<Self> {
        let require = link.trim().strip_prefix("return ")?;
        let path = require.strip_prefix("require(")?.strip_suffix("\"])")?;
        let (path, name) = path.rsplit_once("\"][\"")?;
        let (_, index) = path.rsplit_once("[\"")?;
        Some(Self {
            require,
            index,
            name,
        })
    }

    /// The folder of the package. A link can lead to another realm, by a path in the
    /// game that says nothing about files, but a version is only ever in one of them.
    fn find(&self, project_path: &Path, link: &Path) -> Option<PathBuf> {
        PACKAGE_DIRS
            .map(|dir| project_path.join(dir))
            .into_iter()
            // Should it be in several after all, the link's own realm is right.
            .max_by_key(|dir| {
                let exists = dir.join("_Index").join(self.index).join(self.name).is_dir();
                (exists, link.starts_with(dir))
            })
            .map(|dir| dir.join("_Index").join(self.index).join(self.name))
            .filter(|package| package.is_dir())
    }
}

fn typed_link(require: &str, types: &[String]) -> String {
    format!(
        "local Package = {require}\n{}\nreturn Package\n",
        types.join("\n")
    )
}

/// Declarations that export the types of a package from a module where `Package` is
/// that package.
fn package_types(vfs: &Vfs, package: &Path) -> Result<Vec<String>> {
    let Some(module) = main_module(vfs, package)? else {
        return Ok(Vec::new());
    };
    let source = fs::read_to_string(&module)
        .with_context(|| format!("failed to read {}", module.display()))?;
    // full_moon skips what it can't parse, such as newer syntax. That is only a problem
    // when a type was in there.
    let parsed = full_moon::parse_fallible(&source, LuaVersion::luau());
    let types = exported_types(parsed.ast());
    let expected = source
        .lines()
        .filter(|line| line.starts_with("export type "))
        .count();
    if let Some(error) = parsed.errors().first()
        && types.len() < expected
    {
        tracing::warn!(
            "some types of {} are not available: {error}",
            module.display()
        );
    }
    Ok(types)
}

/// The file that requiring the package runs. Rojo knows, since a package can have a
/// project file that puts it anywhere.
fn main_module(vfs: &Vfs, package: &Path) -> Result<Option<PathBuf>> {
    let package = std::path::absolute(package)?;
    let snapshot = snapshot_from_vfs(&InstanceContext::new(), vfs, &package)?;
    Ok(snapshot
        .filter(|snapshot| snapshot.class_name == "ModuleScript")
        .and_then(|snapshot| {
            snapshot.metadata.relevant_paths.into_iter().find(|path| {
                path.is_file()
                    && path
                        .extension()
                        .is_some_and(|extension| extension == "lua" || extension == "luau")
            })
        }))
}

fn exported_types(ast: &Ast) -> Vec<String> {
    // Types that only exist inside of the module.
    let mut private = BTreeSet::new();
    for stmt in ast.nodes().stmts() {
        match stmt {
            Stmt::TypeDeclaration(declaration) => {
                private.insert(declaration.type_name().token().to_string());
            }
            Stmt::TypeFunction(function) => {
                private.insert(function.function_name().token().to_string());
            }
            _ => {}
        }
    }

    ast.nodes()
        .stmts()
        .filter_map(|stmt| match stmt {
            Stmt::ExportedTypeDeclaration(stmt) => {
                let declaration = stmt.type_declaration();
                let name = declaration.type_name().token();
                Some(match declaration.generics() {
                    Some(generics) => {
                        let (parameters, arguments) = generic_lists(generics, &private);
                        format!("export type {name}<{parameters}> = Package.{name}<{arguments}>")
                    }
                    None => format!("export type {name} = Package.{name}"),
                })
            }
            // Calling a type function looks the same as using a generic type.
            Stmt::ExportedTypeFunction(stmt) => {
                let function = stmt.type_function();
                let name = function.function_name().token();
                let parameters: Vec<String> = function
                    .function_body()
                    .parameters()
                    .iter()
                    .filter_map(|parameter| match parameter {
                        Parameter::Name(name) => Some(name.token().to_string()),
                        // A generic type has no way to pass on any number of types.
                        _ => None,
                    })
                    .collect();
                let parameters = parameters.join(", ");
                Some(if parameters.is_empty() {
                    format!("export type {name} = Package.{name}<>")
                } else {
                    format!("export type {name}<{parameters}> = Package.{name}<{parameters}>")
                })
            }
            _ => None,
        })
        .collect()
}

/// The parameters of a generic type, and the arguments that pass them on.
fn generic_lists(generics: &GenericDeclaration, private: &BTreeSet<String>) -> (String, String) {
    let names: Vec<String> = generics
        .generics()
        .iter()
        .map(|generic| match generic.parameter() {
            GenericParameterInfo::Variadic { name, .. } => format!("{}...", name.token()),
            parameter => source(parameter),
        })
        .collect();
    let mut defaults: Vec<Option<String>> = generics
        .generics()
        .iter()
        .map(|generic| {
            generic
                .default_type()
                .filter(|default| works_outside(default, &names, private))
                .map(source)
        })
        .collect();
    // Once a parameter has a default, all after it need one too.
    if let Some(last) = defaults.iter().rposition(Option::is_none) {
        defaults[..last].fill(None);
    }

    let parameters: Vec<String> = names
        .iter()
        .zip(defaults)
        .map(|(name, default)| match default {
            Some(default) => format!("{name} = {default}"),
            None => name.clone(),
        })
        .collect();
    (parameters.join(", "), names.join(", "))
}

/// Whether a default means the same in the link as in the module. The link has the
/// types that the module exports, but not its private ones, nor its variables.
fn works_outside(default: &TypeInfo, generics: &[String], private: &BTreeSet<String>) -> bool {
    struct Names {
        used: Vec<String>,
        needs_module: bool,
    }
    impl Visitor for Names {
        fn visit_type_info(&mut self, node: &TypeInfo) {
            match node {
                TypeInfo::Basic(name)
                | TypeInfo::Generic { base: name, .. }
                | TypeInfo::GenericPack { name, .. }
                | TypeInfo::VariadicPack { name, .. } => self.used.push(name.token().to_string()),
                TypeInfo::Module { .. } | TypeInfo::Typeof { .. } => self.needs_module = true,
                _ => {}
            }
        }
    }

    let mut names = Names {
        used: Vec::new(),
        needs_module: false,
    };
    full_moon::visitors::Visit::visit(default, &mut names);
    !names.needs_module
        && names
            .used
            .iter()
            .all(|name| generics.contains(name) || !private.contains(name))
}

/// The code of a node on one line, without comments.
fn source(node: &(impl Node + ?Sized)) -> String {
    let mut tokens: Vec<_> = node.tokens().collect();
    // full_moon puts both brackets of a pair before what is in them.
    tokens.sort_by_key(|token| token.start_position());
    let mut code = String::new();
    for token in tokens {
        code.push_str(&token.token().to_string());
        if token.trailing_trivia().next().is_some() {
            code.push(' ');
        }
    }
    code.trim_end().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn types(source: &str) -> Vec<String> {
        let parsed = full_moon::parse_fallible(source, LuaVersion::luau());
        assert!(parsed.errors().is_empty(), "{:?}", parsed.errors());
        exported_types(parsed.ast())
    }

    #[test]
    fn exports_types_but_not_private_ones() {
        assert_eq!(
            types(
                "type Private = number\n\
                 export type Point = { x: Private }\n\
                 export type Map<K, V> = { [K]: V }\n\
                 export type Signal<T...> = (T...) -> ()\n\
                 return {}"
            ),
            [
                "export type Point = Package.Point",
                "export type Map<K, V> = Package.Map<K, V>",
                "export type Signal<T...> = Package.Signal<T...>",
            ]
        );
        assert!(types("local a = 1\nreturn a").is_empty());
    }

    #[test]
    fn keeps_the_defaults_that_work_outside_of_the_module() {
        let default = |default: &str| {
            let source = format!(
                "local Other = require(script.Other)\n\
                 type Private = number\n\
                 type function secret() return types.any end\n\
                 export type Public = string\n\
                 export type Test<T, U = {default}> = {{ T | U }}\n\
                 return {{}}"
            );
            let test = types(&source).pop().expect("a type");
            let parameters = test
                .strip_prefix("export type Test<T, U")
                .and_then(|rest| rest.strip_suffix("> = Package.Test<T, U>"))
                .unwrap_or_else(|| panic!("{test}"));
            parameters.strip_prefix(" = ").map(str::to_string)
        };

        for works in [
            "nil",
            "any",
            "T",
            "Public",
            "Instance",
            "\"text\"",
            "{ Public }",
            "(T, number) -> string?",
            "{ [string]: Public | false }",
        ] {
            assert_eq!(default(works).as_deref(), Some(works));
        }
        for private in [
            "Private",
            "{ Private }",
            "(T) -> Private",
            "Private | nil",
            "secret<>",
            "Other.Thing",
            "typeof(Other)",
        ] {
            assert_eq!(default(private), None, "{private}");
        }
        assert_eq!(
            default("{ -- why\n\ta: number,\n\tb: T,\n}").as_deref(),
            Some("{ a: number, b: T, }")
        );
    }

    #[test]
    fn a_parameter_without_a_default_never_follows_one_that_has_it() {
        assert_eq!(
            types(
                "type Private = number\n\
                 export type Test<A = string, B = Private, C = number, D... = ()> = A\n\
                 return {}"
            ),
            ["export type Test<A, B, C = number, D... = ()> = Package.Test<A, B, C, D...>"]
        );
    }

    #[test]
    fn exports_type_functions() {
        assert_eq!(
            types(
                "export type function pick(object, key) return object end\n\
                 export type function join(first, ...) return first end\n\
                 export type function none() return types.never end\n\
                 return {}"
            ),
            [
                "export type pick<object, key> = Package.pick<object, key>",
                "export type join<first> = Package.join<first>",
                // Luau doesn't allow an empty list of parameters.
                "export type none = Package.none<>",
            ]
        );
    }

    #[test]
    fn only_changes_links_from_wally() {
        let link = "return require(game.ReplicatedStorage.Packages._Index[\"a_b@1.0.0\"][\"b\"])\n";
        let target = Target::parse(link).expect("a link");
        assert_eq!((target.index, target.name), ("a_b@1.0.0", "b"));
        let typed = typed_link(target.require, &["export type A = Package.A".to_string()]);
        assert_eq!(
            typed,
            "local Package = require(game.ReplicatedStorage.Packages._Index[\"a_b@1.0.0\"][\"b\"])\n\
             export type A = Package.A\n\
             return Package\n"
        );
        assert!(Target::parse(&typed).is_none());
        assert!(Target::parse("return {}\n").is_none());
        assert!(Target::parse("return require(script.Parent.Other)\n").is_none());
    }
}
