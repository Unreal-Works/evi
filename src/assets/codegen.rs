//! The Luau table, and its type in TypeScript, that name every asset.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use anyhow::Result;

use crate::config::AssetStyle;

const LUAU_KEYWORDS: &[&str] = &[
    "and", "break", "do", "else", "elseif", "end", "false", "for", "function", "if", "in", "local",
    "nil", "not", "or", "repeat", "return", "then", "true", "until", "while",
];

pub enum Node {
    Folder(BTreeMap<String, Node>),
    Value { content: String, file: String },
}

pub struct Options {
    pub style: AssetStyle,
    pub extensions: bool,
}

/// One table that assets go into.
#[derive(Default)]
pub struct Names {
    root: BTreeMap<String, Node>,
}

impl Names {
    /// Put all of `other` into a table with a name.
    pub fn nest(&mut self, name: String, other: Names) {
        self.root.insert(name, Node::Folder(other.root));
    }

    /// Add an asset under the path it has in the assets folder, such as
    /// `ui/coin.png`. Fails when another file already has that name.
    pub fn insert(&mut self, options: &Options, path: &str, content: String) -> Result<()> {
        let key = if options.extensions {
            path
        } else {
            strip_extension(path)
        };
        let segments: Vec<&str> = match options.style {
            AssetStyle::Flat => vec![key],
            AssetStyle::Nested => key.split('/').collect(),
        };
        let (name, folders) = segments.split_last().expect("split yields a segment");

        let mut folder = &mut self.root;
        for segment in folders {
            let next = folder
                .entry(segment.to_string())
                .or_insert_with(|| Node::Folder(BTreeMap::new()));
            folder = match next {
                Node::Folder(children) => children,
                Node::Value { file, .. } => return Err(clash(path, file, key)),
            };
        }
        match folder.get(*name) {
            None => {
                folder.insert(
                    name.to_string(),
                    Node::Value {
                        content,
                        file: path.to_string(),
                    },
                );
                Ok(())
            }
            Some(Node::Value { file, .. }) => Err(clash(path, file, key)),
            Some(Node::Folder(_)) => Err(clash(path, &format!("{key}/"), key)),
        }
    }

    /// The table, with `depth` as the indentation of the line that it starts on.
    pub fn to_luau(&self, content: bool, depth: usize) -> String {
        let mut out = String::new();
        write_luau(&mut out, &self.root, content, depth);
        out
    }

    /// The type of the table.
    pub fn to_typescript(&self, content: bool, depth: usize) -> String {
        let mut out = String::new();
        write_typescript(&mut out, &self.root, content, depth);
        out
    }
}

fn clash(path: &str, other: &str, key: &str) -> anyhow::Error {
    anyhow::anyhow!(
        "{path} and {other} would both be called \"{key}\", rename one of them or set \
         `extensions = true` under [rbx.assets] in evi.toml"
    )
}

fn strip_extension(path: &str) -> &str {
    let name_start = path.rfind('/').map_or(0, |slash| slash + 1);
    match path[name_start..].rfind('.') {
        Some(dot) if dot > 0 => &path[..name_start + dot],
        _ => path,
    }
}

fn write_luau(out: &mut String, folder: &BTreeMap<String, Node>, content: bool, depth: usize) {
    if folder.is_empty() {
        out.push_str("{}");
        return;
    }
    out.push_str("{\n");
    for (name, node) in folder {
        let indent = "\t".repeat(depth + 1);
        let _ = write!(out, "{indent}{} = ", luau_key(name));
        match node {
            Node::Folder(children) => write_luau(out, children, content, depth + 1),
            Node::Value { content: uri, .. } => {
                let _ = if content {
                    write!(out, "Content.fromUri(\"{}\")", escape(uri))
                } else {
                    write!(out, "\"{}\"", escape(uri))
                };
            }
        }
        out.push_str(",\n");
    }
    out.push_str(&"\t".repeat(depth));
    out.push('}');
}

fn write_typescript(
    out: &mut String,
    folder: &BTreeMap<String, Node>,
    content: bool,
    depth: usize,
) {
    if folder.is_empty() {
        out.push_str("{}");
        return;
    }
    out.push_str("{\n");
    for (name, node) in folder {
        let indent = "\t".repeat(depth + 1);
        let _ = write!(out, "{indent}{}: ", typescript_key(name));
        match node {
            Node::Folder(children) => write_typescript(out, children, content, depth + 1),
            Node::Value { .. } => out.push_str(if content { "Content" } else { "string" }),
        }
        out.push_str(";\n");
    }
    out.push_str(&"\t".repeat(depth));
    out.push('}');
}

/// A name as the key in a Luau table.
pub fn luau_key(name: &str) -> String {
    if is_identifier(name) && !LUAU_KEYWORDS.contains(&name) {
        name.to_string()
    } else {
        format!("[\"{}\"]", escape(name))
    }
}

/// A name as the key in a TypeScript type.
pub fn typescript_key(name: &str) -> String {
    if is_identifier(name) {
        name.to_string()
    } else {
        format!("\"{}\"", escape(name))
    }
}

fn is_identifier(name: &str) -> bool {
    !name.starts_with(|c: char| c.is_ascii_digit())
        && !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Escape text for a Luau or TypeScript string.
pub fn escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(style: AssetStyle, extensions: bool) -> Options {
        Options { style, extensions }
    }

    fn names(options: &Options, paths: &[&str]) -> Result<Names> {
        let mut names = Names::default();
        for (index, path) in paths.iter().enumerate() {
            names.insert(options, path, format!("rbxassetid://{index}"))?;
        }
        Ok(names)
    }

    #[test]
    fn nests_folders_and_drops_extensions() {
        let options = options(AssetStyle::Nested, false);
        let names = names(&options, &["ui/coin.png", "ui/2x.png", "end.ogg"]).expect("no clashes");
        assert_eq!(
            names.to_luau(false, 0),
            "{\n\t[\"end\"] = \"rbxassetid://2\",\n\tui = {\n\
             \t\t[\"2x\"] = \"rbxassetid://1\",\n\t\tcoin = \"rbxassetid://0\",\n\t},\n}"
        );
        assert!(
            names
                .to_luau(true, 1)
                .ends_with("\t\t\tcoin = Content.fromUri(\"rbxassetid://0\"),\n\t\t},\n\t}")
        );
    }

    #[test]
    fn flat_keys_look_like_paths() {
        let options = options(AssetStyle::Flat, true);
        let names = names(&options, &["ui/coin.png"]).expect("no clashes");
        assert!(names.to_luau(false, 0).contains("[\"ui/coin.png\"] = "));
        let types = names.to_typescript(false, 0);
        assert!(types.contains("\"ui/coin.png\": string;"), "{types}");
    }

    #[test]
    fn two_files_with_one_name_are_an_error() {
        let without = options(AssetStyle::Nested, false);
        for paths in [
            ["ui/coin.png", "ui/coin.jpg"],
            ["ui.png", "ui/coin.png"],
            ["ui/coin.png", "ui.png"],
        ] {
            let err = names(&without, &paths).err().expect("clash").to_string();
            assert!(err.contains(paths[1]), "{err}");
        }
        let with = options(AssetStyle::Nested, true);
        assert!(names(&with, &["ui/coin.png", "ui/coin.jpg"]).is_ok());
    }

    #[test]
    fn more_folders_are_tables_of_their_own() {
        let options = options(AssetStyle::Flat, false);
        let mut all = Names::default();
        all.nest(
            "icons".to_string(),
            names(&options, &["ui/coin.png"]).expect("no clashes"),
        );
        all.nest("sounds".to_string(), Names::default());
        assert_eq!(
            all.to_luau(false, 0),
            "{\n\ticons = {\n\t\t[\"ui/coin\"] = \"rbxassetid://0\",\n\t},\n\tsounds = {},\n}"
        );
    }
}
