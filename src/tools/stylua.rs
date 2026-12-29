use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result};
use std::ops::Range;

use similar::{Algorithm, DiffTag, TextDiff};
pub use stylua_lib::Range as StyluaRange;
use stylua_lib::{Config, LineEndings, LuaVersion, OutputVerification, editorconfig, format_code};
use walkdir::WalkDir;

use crate::config::{StyleSections, ToolEntry};
use crate::diagnostics::{self, Diagnostic, FileId, Label, Reporter, Summary};
use crate::tools::formatted::Formatted;
use crate::{parallel, tools};

const CONFIG_FILES: &[&str] = &["stylua.toml", ".stylua.toml"];
const LINE_ENDINGS: &str = "line_endings";

pub fn run_with_summaries(
    entry: &ToolEntry,
    settings: &toml::Table,
    check_only: bool,
    src_dirs: &[PathBuf],
    extra_args: &[String],
    label: &'static str,
    summaries: Option<&mut Vec<Summary>>,
) -> Result<()> {
    let mut check = check_only;
    let mut config_path: Option<PathBuf> = None;
    let mut targets = Vec::new();

    let mut iter = entry.args.iter().chain(extra_args.iter());
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--check" | "-c" => check = true,
            "--config-path" | "-f" => {
                if let Some(value) = iter.next() {
                    config_path = Some(PathBuf::from(value));
                }
            }
            s if s.starts_with('-') => {}
            _ => targets.push(PathBuf::from(arg)),
        }
    }

    if targets.is_empty() {
        targets.extend(src_dirs.iter().cloned());
    }

    if config_path.is_none() {
        tools::warn_about_unused_settings("fmt", settings, CONFIG_FILES);
    }
    let style = load_style(settings, config_path.as_deref())?;
    let mut reporter = Reporter::stderr();
    let files: Vec<PathBuf> = targets
        .iter()
        .flat_map(|target| collect_lua_files(target))
        .collect();
    let total_files = files.len();
    let mut changed_files = 0usize;
    let mut known = Formatted::load(&style);

    // Formatting is nearly all of the work. Reporting and writing stay in order.
    let results = parallel::map(&files, |file_path| {
        let source = fs::read_to_string(file_path)
            .with_context(|| format!("failed to read {}", file_path.display()))?;
        let hash = known.hash(&source);
        if known.contains(file_path, &hash) {
            return Ok(None);
        }
        let formatted = style.format(&source, None);
        anyhow::Ok(Some((source, hash, formatted)))
    });

    for (file_path, result) in files.iter().zip(results) {
        let Some((source, hash, formatted)) = result? else {
            continue;
        };
        let file_id = reporter.add_file(file_path, source);
        let source = reporter.source(file_id);

        let formatted = match formatted {
            Ok(formatted) => formatted,
            Err(stylua_lib::Error::ParseError(errors)) => {
                for err in &errors {
                    reporter.emit(&diagnostics::parse_error(file_id, err));
                }
                continue;
            }
            Err(err) => {
                reporter.emit(&Diagnostic::error().with_code("format_error").with_message(
                    format!(
                        "failed to format {}: {err}",
                        diagnostics::display_path(file_path)
                    ),
                ));
                continue;
            }
        };

        if formatted == source {
            known.insert(file_path, hash);
            continue;
        }
        if check {
            let diagnostic = unformatted_diagnostic(&reporter, file_id, &formatted);
            reporter.emit(&diagnostic);
        } else {
            changed_files += 1;
            fs::write(file_path, formatted)
                .with_context(|| format!("failed to write {}", file_path.display()))?;
        }
    }

    known.save();

    if !check {
        tracing::debug!(changed = changed_files, files = total_files, "formatted");
    }
    reporter.finish_with(label, Some(total_files), summaries)
}

/// Most hunks labelled in a single unformatted-file diagnostic.
const MAX_HUNK_LABELS: usize = 8;
/// Hunks spanning more lines than this only label their first line.
const MAX_HUNK_LINES: usize = 6;

/// Build an `error[unformatted]` diagnostic that points at every region stylua
/// would rewrite, with the expected text where it fits on one line.
fn unformatted_diagnostic(
    reporter: &Reporter,
    file_id: FileId,
    formatted: &str,
) -> Diagnostic<FileId> {
    let source = reporter.source(file_id);
    let diff = TextDiff::from_lines(source, formatted);
    let new_lines = diff.new_slices();
    let hunks = formatting_hunks(diff.old_slices(), new_lines);

    let mut labels = Vec::new();
    for (old, new) in hunks.iter().take(MAX_HUNK_LABELS).cloned() {
        let range = if old.is_empty() {
            // Pure insertion: point at the start of the line it goes before.
            let at = reporter
                .line_range(file_id, old.start)
                .map(|r| r.start)
                .unwrap_or(source.len());
            diagnostics::widen_empty_range(source, at..at)
        } else {
            let last_line = if old.len() > MAX_HUNK_LINES {
                old.start
            } else {
                old.end - 1
            };
            let start = reporter.line_range(file_id, old.start).map(|r| r.start);
            let end = reporter.line_range(file_id, last_line).map(|r| r.end);
            match (start, end) {
                (Some(start), Some(end)) => start..end,
                _ => continue,
            }
        };

        let expected: Vec<&str> = new_lines[new.clone()]
            .iter()
            .map(|line| line.trim_end_matches(['\n', '\r']))
            .collect();
        let message = match (old.len(), expected.as_slice()) {
            (_, []) => "remove this".to_string(),
            (0, [line]) if line.trim().is_empty() => "insert a blank line here".to_string(),
            (0, [line]) => format!("insert `{}` here", truncate(line.trim())),
            (_, [line]) if line.trim().is_empty() => "expected a blank line".to_string(),
            (_, [line]) => format!("expected `{}`", truncate(line.trim())),
            (n, lines) if n > MAX_HUNK_LINES => {
                format!(
                    "{n} lines starting here would be reformatted into {}",
                    lines.len()
                )
            }
            (_, lines) => format!("would be reformatted into {} lines", lines.len()),
        };

        let label = if labels.is_empty() {
            Label::primary(file_id, range)
        } else {
            Label::secondary(file_id, range)
        };
        labels.push(label.with_message(message));
    }

    let mut notes = Vec::new();
    if hunks.len() > MAX_HUNK_LABELS {
        notes.push(format!(
            "{} more region(s) would also be reformatted",
            hunks.len() - MAX_HUNK_LABELS
        ));
    }
    notes.push("run `evi fmt` to format this file".to_string());

    Diagnostic::error()
        .with_code("unformatted")
        .with_message("file is not formatted")
        .with_labels(labels)
        .with_notes(notes)
}

type Hunk = (Range<usize>, Range<usize>);

/// Line ranges (old, new) that stylua would change.
///
/// Lines are aligned while ignoring whitespace, which is what most formatting
/// changes touch. That keeps a respaced line paired with its own rewrite
/// instead of with whichever `end` happened to match exactly. Whitespace-only
/// differences then become one hunk per line.
fn formatting_hunks(old_lines: &[&str], new_lines: &[&str]) -> Vec<Hunk> {
    let normalize = |line: &&str| {
        line.chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    };
    let old_norm: Vec<String> = old_lines.iter().map(normalize).collect();
    let new_norm: Vec<String> = new_lines.iter().map(normalize).collect();
    let trimmed = |line: &str| line.trim_end_matches(['\n', '\r']).to_string();

    let mut hunks = Vec::new();
    for op in similar::capture_diff_slices(Algorithm::Myers, &old_norm, &new_norm) {
        let (old, new) = (op.old_range(), op.new_range());
        if op.tag() == DiffTag::Equal {
            hunks.extend(
                old.zip(new)
                    .filter(|&(o, n)| trimmed(old_lines[o]) != trimmed(new_lines[n]))
                    .map(|(o, n)| (o..o + 1, n..n + 1)),
            );
        } else if old.len() == new.len() && old.len() <= MAX_HUNK_LINES {
            hunks.extend(old.zip(new).map(|(o, n)| (o..o + 1, n..n + 1)));
        } else {
            hunks.push((old, new));
        }
    }
    hunks
}

fn truncate(line: &str) -> String {
    const MAX: usize = 60;
    if line.chars().count() <= MAX {
        line.to_string()
    } else {
        let cut: String = line.chars().take(MAX - 1).collect();
        format!("{cut}…")
    }
}

pub fn run_raw(entry: &ToolEntry, settings: &toml::Table, extra_args: &[String]) -> Result<()> {
    run_with_summaries(entry, settings, false, &[], extra_args, "stylua", None)
}

/// Format generated code the way that `evi fmt` would.
pub fn format_generated(settings: &toml::Table, source: &str) -> Result<String> {
    load_style(settings, None)?
        .format(source, None)
        .context("failed to format generated code")
}

/// StyLua's settings, and whether files keep their line endings.
#[derive(Debug, Clone, Copy)]
pub struct Style {
    config: Config,
    /// The case without a `line_endings` setting, because Git for Windows checks
    /// files out with CRLF.
    keep_line_endings: bool,
}

impl Style {
    fn format(
        &self,
        source: &str,
        range: Option<StyluaRange>,
    ) -> Result<String, stylua_lib::Error> {
        let mut config = self.config;
        if self.keep_line_endings {
            config.line_endings = line_endings(source);
        }
        format_code(source, config, range, OutputVerification::None)
    }
}

/// What the first line of `source` ends with.
fn line_endings(source: &str) -> LineEndings {
    match source.split_once('\n') {
        Some((line, _)) if line.ends_with('\r') => LineEndings::Windows,
        _ => LineEndings::Unix,
    }
}

struct CachedStyle {
    mtime: Option<SystemTime>,
    style: Style,
}

/// Reusable stylua runner that resolves the nearest stylua.toml, .stylua.toml or
/// evi.toml for each file and caches parsed configs with mtime-based reloading.
#[derive(Default)]
pub struct StyluaRunner {
    cache: HashMap<Option<PathBuf>, CachedStyle>,
}

impl StyluaRunner {
    pub fn format_text(
        &mut self,
        file_path: &Path,
        source: &str,
        range: Option<StyluaRange>,
    ) -> Result<Option<String>> {
        let style = self.style_for_file(file_path)?;
        match style.format(source, range) {
            Ok(formatted) if formatted == source => Ok(None),
            Ok(formatted) => Ok(Some(formatted)),
            // Skip syntax errors here because luau-lsp already reports them accurately.
            Err(stylua_lib::Error::ParseError(_)) => Ok(None),
            Err(err) => {
                Err(err).with_context(|| format!("failed to format {}", file_path.display()))
            }
        }
    }

    fn style_for_file(&mut self, file_path: &Path) -> Result<Style> {
        let config_path = tools::closest_settings(file_path, CONFIG_FILES);
        let Some(ref path) = config_path else {
            return Ok(load_editorconfig_or_default(file_path));
        };

        let mtime = fs::metadata(path).ok().and_then(|m| m.modified().ok());
        let needs_reload = match self.cache.get(&config_path) {
            Some(entry) => entry.mtime != mtime,
            None => true,
        };

        if needs_reload {
            let style = parse_style_file(path)?;
            self.cache.insert(config_path, CachedStyle { mtime, style });
            return Ok(style);
        }

        Ok(self
            .cache
            .get(&config_path)
            .expect("stylua config cache entry was just populated")
            .style)
    }
}

/// StyLua's own defaults, except that every file is Luau.
fn default_config() -> Config {
    let mut config = Config::new();
    config.syntax = LuaVersion::Luau;
    config
}

/// The settings under [fmt] in evi.toml, on top of the defaults.
pub fn parse_settings(settings: &toml::Table) -> Result<Style> {
    let mut config: Config = settings
        .clone()
        .try_into()
        .context("invalid settings under [fmt]")?;
    if !settings.contains_key("syntax") {
        config.syntax = default_config().syntax;
    }
    Ok(Style {
        config,
        keep_line_endings: !settings.contains_key(LINE_ENDINGS),
    })
}

fn load_editorconfig_or_default(file_path: &Path) -> Style {
    let load = |line_endings| {
        let mut config = default_config();
        config.line_endings = line_endings;
        editorconfig::parse(config, file_path)
    };
    match (load(LineEndings::Unix), load(LineEndings::Windows)) {
        (Ok(config), Ok(other)) => Style {
            config,
            // Without `end_of_line`, each has what it started with.
            keep_line_endings: config.line_endings != other.line_endings,
        },
        (Err(err), _) | (_, Err(err)) => {
            tracing::warn!(path = %file_path.display(), %err, "failed to load editorconfig for stylua");
            Style {
                config: default_config(),
                keep_line_endings: true,
            }
        }
    }
}

fn parse_style_file(path: &Path) -> Result<Style> {
    if tools::is_evi_toml(path) {
        return parse_settings(&StyleSections::read(path)?.fmt);
    }
    let raw =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let parse = || {
        anyhow::Ok(Style {
            config: toml::from_str(&raw)?,
            keep_line_endings: !toml::from_str::<toml::Table>(&raw)?.contains_key(LINE_ENDINGS),
        })
    };
    parse().with_context(|| format!("failed to parse {}", path.display()))
}

fn load_style(settings: &toml::Table, explicit: Option<&Path>) -> Result<Style> {
    let own = explicit
        .map(PathBuf::from)
        .or_else(|| tools::own_settings(CONFIG_FILES));
    match own {
        Some(path) => parse_style_file(&path),
        None => parse_settings(settings),
    }
}

fn collect_lua_files(target: &Path) -> Vec<PathBuf> {
    if !target.exists() {
        return Vec::new();
    }
    if target.is_file() {
        return vec![target.to_path_buf()];
    }

    WalkDir::new(target)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .filter(|path| {
            matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("lua" | "luau")
            )
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_temp_dir(prefix: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock moved backwards")
            .as_nanos();
        std::env::temp_dir().join(format!("{prefix}-{}-{nanos}", std::process::id()))
    }

    #[test]
    fn aligns_hunks_ignoring_whitespace() {
        let old = [
            "local a   =   1\n",
            "\n",
            "\n",
            "\n",
            "local function f(x:number)\n",
            "\treturn x\n",
            "end\n",
            "if a then print(a) end\n",
        ];
        let new = [
            "local a = 1\n",
            "\n",
            "local function f(x: number)\n",
            "    return x\n",
            "end\n",
            "\n",
            "if a then\n",
            "    print(a)\n",
            "end\n",
        ];
        assert_eq!(
            formatting_hunks(&old, &new),
            vec![
                (0..1, 0..1),
                (2..4, 2..2),
                (4..5, 2..3),
                (5..6, 3..4),
                (7..8, 5..9),
            ]
        );
    }

    #[test]
    fn runner_formats_and_skips_parse_errors() {
        let dir = unique_temp_dir("evi-stylua-basic");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("test.luau");

        let mut runner = StyluaRunner::default();
        let formatted = runner
            .format_text(&file, "local   x   =   1", None)
            .unwrap()
            .expect("expected formatted output");
        assert_eq!(formatted, "local x = 1\n");

        assert_eq!(runner.format_text(&file, &formatted, None).unwrap(), None);
        assert_eq!(runner.format_text(&file, "local x = ", None).unwrap(), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn runner_walks_up_to_find_stylua_toml() {
        let root = unique_temp_dir("evi-stylua-config");
        let nested = root.join("src").join("sub");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.join("stylua.toml"), "quote_style = \"ForceSingle\"\n").unwrap();
        let file = nested.join("hello.luau");

        let mut runner = StyluaRunner::default();
        let formatted = runner
            .format_text(&file, "local s = \"hi\"\n", None)
            .unwrap()
            .expect("expected quote rewrite");
        assert_eq!(formatted, "local s = 'hi'\n");

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn runner_uses_the_closest_settings() {
        let root = unique_temp_dir("evi-stylua-evi-toml");
        let nested = root.join("game").join("src");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.join("stylua.toml"), "quote_style = \"ForceSingle\"\n").unwrap();
        let evi_toml = root.join("game").join("evi.toml");
        fs::write(&evi_toml, "[fmt]\nindent_type = \"Spaces\"\n").unwrap();
        let file = nested.join("hello.luau");
        let source = "do\n\tprint(\"hi\")\nend\n";

        let mut runner = StyluaRunner::default();
        let mut format = || runner.format_text(&file, source, None).unwrap();
        assert_eq!(format().as_deref(), Some("do\n    print(\"hi\")\nend\n"));

        // In one folder, StyLua's own file goes first.
        let own = root.join("game").join(".stylua.toml");
        fs::write(&own, "quote_style = \"ForceSingle\"\n").unwrap();
        assert_eq!(format().as_deref(), Some("do\n\tprint('hi')\nend\n"));

        // An evi.toml without settings stands for the defaults.
        fs::remove_file(&own).unwrap();
        fs::remove_file(&evi_toml).unwrap();
        fs::create_dir_all(root.join("game/src")).unwrap();
        fs::write(nested.join("evi.toml"), "").unwrap();
        assert_eq!(format(), None);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn runner_follows_end_of_line_in_an_editorconfig() {
        let dir = unique_temp_dir("evi-stylua-editorconfig");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("hello.luau");
        let mut runner = StyluaRunner::default();
        let mut format = |settings: &str, source: &str| {
            let settings = format!("root = true\n[*]\n{settings}\n");
            fs::write(dir.join(".editorconfig"), settings).unwrap();
            runner.format_text(&file, source, None).unwrap()
        };
        let (lf, crlf) = ("local x = 1\n", "local x = 1\r\n");
        assert_eq!(format("end_of_line = crlf", lf).as_deref(), Some(crlf));
        assert_eq!(format("end_of_line = lf", crlf).as_deref(), Some(lf));
        assert_eq!(format("indent_style = tab", crlf), None);
        assert_eq!(format("indent_style = tab", lf), None);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_start_from_luau_and_reject_typos() {
        let parse = |settings: &str| parse_settings(&toml::from_str(settings).unwrap());
        assert_eq!(
            parse("column_width = 80").unwrap().config.syntax,
            LuaVersion::Luau
        );
        assert_eq!(
            parse("syntax = \"Lua51\"").unwrap().config.syntax,
            LuaVersion::Lua51
        );
        let err = format!("{:#}", parse("column_widht = 80").unwrap_err());
        assert!(err.contains("[fmt]"), "{err}");
        assert!(err.contains("column_widht"), "{err}");
    }

    #[test]
    fn runner_formats_requested_range_only() {
        let dir = unique_temp_dir("evi-stylua-range");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("range.luau");
        let source = "local   a   =   1\nlocal   b   =   2\n";
        let line_two_start = source.find("local   b").unwrap();

        let mut runner = StyluaRunner::default();
        let formatted = runner
            .format_text(
                &file,
                source,
                Some(StyluaRange::from_values(
                    Some(line_two_start),
                    Some(source.len()),
                )),
            )
            .unwrap()
            .expect("expected partial format");
        assert_eq!(formatted, "local   a   =   1\nlocal b = 2\n");

        let _ = fs::remove_dir_all(&dir);
    }
}
