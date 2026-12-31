use std::ffi::CString;
use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::raw::{c_char, c_int};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::{Context, Result};
use serde_json::json;

use crate::config::{AnalyzeConfig, LuauLspConfig};
use crate::diagnostics::{self, Diagnostic, FileId, Label, Reporter, Severity, Summary};
use crate::parallel;
use crate::tools::ToolExitError;

const EMBEDDED_ROBLOX_DEFS: &str =
    include_str!("../../vendor/luau-lsp/scripts/globalTypes.None.d.luau");

unsafe extern "C" {
    fn evi_luau_lsp_run(argc: c_int, argv: *mut *mut c_char) -> c_int;
    fn evi_luau_analyze_start();
    fn evi_luau_analyze_work();
    fn evi_luau_analyze_stop() -> usize;
    fn evi_luau_lsp_write_stderr(data: *const c_char, len: usize);
}

pub fn write_orig_stderr(bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    unsafe { evi_luau_lsp_write_stderr(bytes.as_ptr().cast::<c_char>(), bytes.len()) };
}

static PENDING_DIAGNOSTIC: Mutex<Option<(LogLevel, String)>> = Mutex::new(None);

/// Set while an `analyze` run should render its diagnostics as code frames.
static REPORTER: Mutex<Option<Reporter>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogLevel {
    Error,
    Warn,
    Debug,
}

/// A diagnostic header line printed by `luau-lsp analyze`, in either the
/// default (`name(line,col): Kind: msg`) or GNU
/// (`name:line.col-endLine.endCol: Kind: msg`) format. Lines and columns are
/// 1-based; the GNU end column is inclusive.
#[derive(Debug, Clone, PartialEq, Eq)]
struct DiagnosticLine<'a> {
    name: &'a str,
    start: (usize, Option<usize>),
    end: Option<(usize, usize)>,
    kind: &'a str,
    message: &'a str,
    level: LogLevel,
}

fn parse_digits(s: &str) -> Option<usize> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

fn classify_diagnostic_type(kind: &str) -> Option<LogLevel> {
    if matches!(kind, "TypeError" | "SyntaxError" | "ASSERTION FAILED") {
        Some(LogLevel::Error)
    } else if !kind.is_empty() && kind.bytes().all(|b| b.is_ascii_alphanumeric()) {
        Some(LogLevel::Warn)
    } else {
        None
    }
}

fn parse_diagnostic_line(line: &str) -> Option<DiagnosticLine<'_>> {
    // Default and assertion formats: name(line,col): Type: msg or file(line): ASSERTION FAILED: expr
    for (idx, _) in line.match_indices("): ") {
        let head = &line[..idx];
        let rest = &line[idx + 3..];
        let Some(open) = head.rfind('(') else {
            continue;
        };
        let loc = &head[open + 1..];
        let start = match loc.split_once(',') {
            Some((l, c)) => match (parse_digits(l), parse_digits(c)) {
                (Some(l), Some(c)) => (l, Some(c)),
                _ => continue,
            },
            None => match parse_digits(loc) {
                Some(l) => (l, None),
                None => continue,
            },
        };
        let Some((kind, message)) = rest.split_once(": ") else {
            continue;
        };
        if let Some(level) = classify_diagnostic_type(kind) {
            return Some(DiagnosticLine {
                name: &head[..open],
                start,
                end: None,
                kind,
                message,
                level,
            });
        }
    }

    // GNU format: name:line.col-endLine.endCol: Type: msg
    for (idx, _) in line.match_indices(": ") {
        let head = &line[..idx];
        let rest = &line[idx + 2..];
        let Some((name, span)) = head.rsplit_once(':') else {
            continue;
        };
        let Some((start, end)) = span.split_once('-') else {
            continue;
        };
        let parse_pos = |p: &str| {
            let (l, c) = p.split_once('.')?;
            Some((parse_digits(l)?, parse_digits(c)?))
        };
        let (Some(start), Some(end)) = (parse_pos(start), parse_pos(end)) else {
            continue;
        };
        let Some((kind, message)) = rest.split_once(": ") else {
            continue;
        };
        if let Some(level) = classify_diagnostic_type(kind) {
            return Some(DiagnosticLine {
                name,
                start: (start.0, Some(start.1)),
                end: Some(end),
                kind,
                message,
                level,
            });
        }
    }

    None
}

fn is_diagnostic_line(line: &str) -> bool {
    parse_diagnostic_line(line).is_some()
}

/// Strip the ` [game/...]` DataModel suffix luau-lsp appends to sourcemap
/// paths, leaving the real file path.
fn real_path(name: &str) -> &str {
    match name.rfind(" [") {
        Some(idx) if name.ends_with(']') => &name[..idx],
        _ => name,
    }
}

/// Luau prints long types on their own indented lines. Short messages read
/// better collapsed onto the header; long ones keep their layout in a note.
fn split_message(message: &str) -> (String, Option<String>) {
    const MAX_HEADER: usize = 120;
    let mut lines = message.lines();
    let first = lines.next().unwrap_or_default().trim_end().to_string();
    let rest: Vec<&str> = lines.collect();
    if rest.is_empty() {
        return (first, None);
    }

    let collapsed = std::iter::once(first.as_str())
        .chain(rest.iter().map(|l| l.trim()))
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if collapsed.chars().count() <= MAX_HEADER {
        return (collapsed, None);
    }

    let note = rest
        .iter()
        .map(|l| l.replace('\t', "    "))
        .collect::<Vec<_>>()
        .join("\n");
    (first, Some(note))
}

fn build_diagnostic(
    reporter: &mut Reporter,
    parsed: &DiagnosticLine<'_>,
    message: &str,
) -> Diagnostic<FileId> {
    let severity = match parsed.level {
        LogLevel::Error => Severity::Error,
        _ => Severity::Warning,
    };
    let (header, note) = split_message(message);
    let mut diagnostic = Diagnostic::new(severity)
        .with_code(parsed.kind)
        .with_message(header);
    let mut notes: Vec<String> = note.into_iter().collect();

    let path = Path::new(real_path(parsed.name));
    let (line, column) = (
        parsed.start.0.saturating_sub(1),
        parsed.start.1.unwrap_or(1).saturating_sub(1),
    );
    let range = reporter.load_file(path).and_then(|file| {
        let start = reporter.offset(file, line, column)?;
        let end = match parsed.end {
            // GNU end column is 1-based inclusive, i.e. a 0-based exclusive offset.
            Some((end_line, end_col)) => reporter
                .offset(file, end_line.saturating_sub(1), end_col)
                .filter(|end| *end >= start)
                .unwrap_or(start),
            None if parsed.start.1.is_none() => reporter.line_range(file, line)?.end,
            None => start,
        };
        Some((
            file,
            diagnostics::widen_empty_range(reporter.source(file), start..end),
        ))
    });

    match range {
        Some((file, range)) => {
            diagnostic = diagnostic.with_labels(vec![Label::primary(file, range)]);
        }
        None => {
            let location = match parsed.start.1 {
                Some(col) => format!(
                    "{}:{}:{col}",
                    diagnostics::display_path(path),
                    parsed.start.0
                ),
                None => format!("{}:{}", diagnostics::display_path(path), parsed.start.0),
            };
            notes.insert(0, format!("at {location}"));
        }
    }
    diagnostic.with_notes(notes)
}

/// Emit a complete (possibly multi-line) diagnostic block, as a code frame when
/// rendering is enabled and as a plain log line otherwise.
fn emit_diagnostic(level: LogLevel, block: &str) {
    let mut guard = REPORTER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(reporter) = guard.as_mut() {
        let (first, rest) = block.split_once('\n').unwrap_or((block, ""));
        if let Some(parsed) = parse_diagnostic_line(first) {
            let message = if rest.is_empty() {
                parsed.message.to_string()
            } else {
                format!("{}\n{rest}", parsed.message)
            };
            let diagnostic = build_diagnostic(reporter, &parsed, &message);
            reporter.emit(&diagnostic);
            return;
        }
    }
    drop(guard);
    emit_log(level, block);
}

fn parse_log_line(line: &str) -> Option<(LogLevel, &str)> {
    if let Some(msg) = line.strip_prefix("[ERROR] ") {
        Some((LogLevel::Error, msg))
    } else if let Some(msg) = line.strip_prefix("[WARN] ") {
        // luau-lsp emits this even during one-shot analyze runs with no LSP client.
        if msg.starts_with("client does not allow didChangeWatchedFiles") {
            Some((LogLevel::Debug, msg))
        } else {
            Some((LogLevel::Warn, msg))
        }
    } else if let Some(msg) = line.strip_prefix("[INFO] ") {
        Some((LogLevel::Debug, msg))
    } else if let Some(msg) = line.strip_prefix("[LOG] ") {
        Some((LogLevel::Debug, msg))
    } else if let Some(msg) = line.strip_prefix("warning: ") {
        Some((LogLevel::Warn, msg))
    } else if let Some(msg) = line.strip_prefix("WARNING: ") {
        Some((LogLevel::Warn, msg))
    } else if let Some(msg) = line.strip_prefix("error: ") {
        Some((LogLevel::Error, msg))
    } else if line.starts_with("Error opening ")
        || line.starts_with("Failed to ")
        || line.starts_with("Cannot get ")
        || line.starts_with("Sourcemap parsing failed")
    {
        Some((LogLevel::Error, line))
    } else if let Some(parsed) = parse_diagnostic_line(line) {
        Some((parsed.level, line))
    } else {
        None
    }
}

fn emit_log(level: LogLevel, msg: &str) {
    match level {
        LogLevel::Error => tracing::error!("{msg}"),
        LogLevel::Warn => tracing::warn!("{msg}"),
        LogLevel::Debug => tracing::debug!("{msg}"),
    }
}

fn handle_log_line(
    pending: &mut Option<(LogLevel, String)>,
    line: &str,
) -> Option<(LogLevel, String)> {
    if let Some((level, msg)) = parse_log_line(line) {
        let flushed = pending.take();
        if is_diagnostic_line(line) {
            *pending = Some((level, msg.to_string()));
            return flushed;
        }
        emit_log(level, msg);
        return flushed;
    }

    if let Some((_, buf)) = pending.as_mut() {
        buf.push('\n');
        buf.push_str(line);
        return None;
    }

    let mut out = String::with_capacity(line.len() + 1);
    out.push_str(line);
    out.push('\n');
    write_orig_stderr(out.as_bytes());
    None
}

#[unsafe(no_mangle)]
extern "C" fn evi_luau_lsp_log(data: *const c_char, len: usize) {
    if data.is_null() || len == 0 {
        return;
    }

    let _ = std::panic::catch_unwind(|| {
        let bytes = unsafe { std::slice::from_raw_parts(data.cast::<u8>(), len) };
        let line = String::from_utf8_lossy(bytes);
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            return;
        }

        let flushed = {
            let mut pending = PENDING_DIAGNOSTIC.lock().unwrap_or_else(|e| e.into_inner());
            handle_log_line(&mut pending, line)
        };
        if let Some((level, msg)) = flushed {
            emit_diagnostic(level, &msg);
        }
    });
}

#[unsafe(no_mangle)]
extern "C" fn evi_luau_lsp_log_flush() {
    let _ = std::panic::catch_unwind(|| {
        let flushed = PENDING_DIAGNOSTIC
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((level, msg)) = flushed {
            emit_diagnostic(level, &msg);
        }
    });
}

pub const DEFAULT_IGNORE_GLOBS: &[&str] = &[
    "**/Packages/**",
    "**/ServerPackages/**",
    "**/DevPackages/**",
];

/// Normalize the FFlag-related arguments out of a luau-lsp argument list.
///
/// `--flag:KEY=VALUE`, `--flag=KEY=VALUE` and `--flag KEY=VALUE` are all
/// rewritten to `--flag:KEY=VALUE`; `--no-flags-enabled` is kept as-is. Every
/// other argument is dropped. These are the only configured arguments that are
/// valid for every luau-lsp subcommand, so they are safe to forward to `lsp`.
pub fn fflag_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let value = if arg == "--flag" {
            iter.next().map(String::as_str)
        } else if let Some(rest) = arg
            .strip_prefix("--flag:")
            .or_else(|| arg.strip_prefix("--flag="))
        {
            Some(rest)
        } else {
            if arg == "--no-flags-enabled" {
                out.push(arg.clone());
            }
            continue;
        };
        if let Some(value) = value {
            out.push(format!("--flag:{value}"));
        }
    }
    out
}

/// Return all arguments that are not FFlag arguments.
fn non_fflag_args(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--flag" {
            let _ = iter.next();
        } else if arg.starts_with("--flag:")
            || arg.starts_with("--flag=")
            || arg == "--no-flags-enabled"
        {
            continue;
        } else {
            out.push(arg.clone());
        }
    }
    out
}

/// Split a normalized `--flag:KEY=VALUE` argument into `(KEY, VALUE)`.
pub fn fflag_pair(arg: &str) -> Option<(&str, &str)> {
    let (name, value) = arg.strip_prefix("--flag:")?.split_once('=')?;
    let name = name.trim();
    (!name.is_empty()).then_some((name, value.trim()))
}

/// Resolve the effective FFlag arguments for a luau-lsp configuration.
///
/// Precedence from lowest to highest: `solver`, `fflags`, and raw FFlag entries
/// in `args`.
pub fn resolved_fflags(config: &LuauLspConfig) -> Vec<String> {
    let mut flags: Vec<(String, String)> = vec![(
        "LuauSolverV2".to_string(),
        config.settings.solver.as_flag_value().to_string(),
    )];
    let mut no_flags_enabled = false;

    let mut set_flag = |key: &str, value: String| {
        if let Some((_, existing)) = flags.iter_mut().find(|(k, _)| k == key) {
            *existing = value;
        } else {
            flags.push((key.to_string(), value));
        }
    };

    for (key, value) in &config.settings.fflags {
        let key = key.trim();
        if !key.is_empty() {
            set_flag(key, value.as_flag_string());
        }
    }

    for arg in fflag_args(&config.tool.args) {
        if arg == "--no-flags-enabled" {
            no_flags_enabled = true;
        } else if let Some((key, value)) = fflag_pair(&arg) {
            set_flag(key, value.to_string());
        }
    }

    let mut out: Vec<String> = flags
        .into_iter()
        .map(|(k, v)| format!("--flag:{k}={v}"))
        .collect();
    if no_flags_enabled {
        out.push("--no-flags-enabled".to_string());
    }
    out
}

/// Resolve the effective ignore globs, combining default Wally package ignores
/// with any user-configured globs.
pub fn resolved_ignores(config: &AnalyzeConfig) -> Vec<String> {
    let mut globs: Vec<String> = DEFAULT_IGNORE_GLOBS
        .iter()
        .map(|g| (*g).to_string())
        .collect();
    for glob in &config.ignore {
        if !globs.contains(glob) {
            globs.push(glob.clone());
        }
    }
    globs
}

/// The `.luaurc` that the settings in evi.toml stand for. Paths of aliases are
/// made absolute, because the file isn't in the project.
fn luaurc_contents(
    config: &AnalyzeConfig,
    project_root: &Path,
    src_dirs: &[PathBuf],
) -> Result<String> {
    let mut luaurc = json!({ "languageMode": config.language_mode });
    if !config.lint.is_empty() {
        luaurc["lint"] = json!(config.lint);
    }
    if config.lint_errors {
        luaurc["lintErrors"] = json!(true);
    }
    if !config.globals.is_empty() {
        luaurc["globals"] = json!(config.globals);
    }
    let aliases = crate::aliases::for_luaurc(&config.aliases, project_root, src_dirs)?;
    if !aliases.is_empty() {
        luaurc["aliases"] = json!(aliases);
    }
    Ok(luaurc.to_string())
}

/// The `.luaurc` that the ones in the project go on top of: `base_luaurc`, or a
/// temporary file with the settings from evi.toml. Equal settings share a file.
pub fn resolved_base_luaurc(
    config: &AnalyzeConfig,
    project_root: &Path,
    src_dirs: &[PathBuf],
) -> Result<Option<PathBuf>> {
    if let Some(configured) = &config.base_luaurc {
        return Ok((!configured.as_os_str().is_empty()).then(|| project_root.join(configured)));
    }

    let contents = luaurc_contents(config, project_root, src_dirs)?;
    let mut hasher = DefaultHasher::new();
    contents.hash(&mut hasher);
    let dir = std::env::temp_dir().join("evi-luaurc");
    let path = dir.join(format!("{:016x}.luaurc", hasher.finish()));
    write_shared(&path, &contents)?;
    Ok(Some(path))
}

/// Write a temporary file that other evis use as well, unless it is there already.
pub fn write_shared(path: &Path, contents: &str) -> Result<()> {
    static COUNT: AtomicUsize = AtomicUsize::new(0);

    if fs::read_to_string(path).is_ok_and(|current| current == contents) {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    }
    // Another evi may be reading the file, so it has to be complete at once.
    let count = COUNT.fetch_add(1, Ordering::Relaxed);
    let partial = path.with_extension(format!("{}-{count}.tmp", std::process::id()));
    fs::write(&partial, contents)
        .and_then(|()| fs::rename(&partial, path))
        .with_context(|| format!("failed to write {}", path.display()))
}

pub fn has_flag(args: &[String], name: &str) -> bool {
    let prefix_eq = format!("{name}=");
    let prefix_colon = format!("{name}:");
    args.iter()
        .any(|arg| arg == name || arg.starts_with(&prefix_eq) || arg.starts_with(&prefix_colon))
}

fn explicit_ignore_globs(args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if arg == "--ignore" {
            if let Some(val) = iter.next() {
                out.push(val.clone());
            }
        } else if let Some(val) = arg.strip_prefix("--ignore=") {
            out.push(val.to_string());
        }
    }
    out
}

pub fn run_raw(entry: &LuauLspConfig, extra_args: &[String]) -> Result<()> {
    run_raw_with_summaries(entry, extra_args, "luau-lsp", None)
}

pub fn run_raw_with_summaries(
    entry: &LuauLspConfig,
    extra_args: &[String],
    label: &'static str,
    summaries: Option<&mut Vec<Summary>>,
) -> Result<()> {
    let is_analyze = extra_args.first().is_some_and(|a| a == "analyze");
    // An explicit --formatter means the caller wants luau-lsp's own output
    // (e.g. for CI problem matchers), so only render frames otherwise.
    let render = is_analyze
        && !entry
            .tool
            .args
            .iter()
            .chain(extra_args.iter())
            .any(|arg| arg == "--formatter" || arg.starts_with("--formatter="));
    if !render {
        return run_cli(entry, extra_args);
    }

    // The GNU format carries the end position, giving exact spans.
    let mut args = extra_args.to_vec();
    args.insert(1, "--formatter=gnu".to_string());

    // Decide on color before luau-lsp redirects stderr into a pipe.
    *REPORTER.lock().unwrap_or_else(|e| e.into_inner()) = Some(Reporter::with_sink(
        diagnostics::stderr_supports_color(),
        write_orig_stderr,
    ));
    let result = run_cli(entry, &args);
    let reporter = REPORTER.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(reporter) = reporter {
        reporter.record_summary(label, None, summaries);
    }
    result
}

fn run_cli(entry: &LuauLspConfig, extra_args: &[String]) -> Result<()> {
    let mut raw_args = Vec::with_capacity(1 + entry.tool.args.len() + extra_args.len() + 4);
    raw_args.push(CString::new("luau-lsp")?);
    // luau-lsp expects flags after subcommands like analyze, lsp, and require-graph.
    if let Some((first, rest)) = extra_args.split_first() {
        if matches!(first.as_str(), "analyze" | "lsp" | "require-graph") {
            raw_args.push(CString::new(first.as_str())?);
            // Configured args are usually written for `analyze` (e.g. --ignore),
            // which the `lsp` subcommand rejects; only FFlags carry over.
            let mut configured = resolved_fflags(entry);
            if first != "lsp" {
                configured.extend(non_fflag_args(&entry.tool.args));
            }
            if !has_flag(&configured, "--base-luaurc") && !has_flag(rest, "--base-luaurc") {
                if let Some(luaurc) =
                    resolved_base_luaurc(&entry.settings, Path::new("."), &entry.src_dirs)?
                {
                    configured.push(format!("--base-luaurc={}", luaurc.display()));
                }
            }
            // argparse rejects a repeated `--no-flags-enabled` (the editor client
            // passes it too), so keep only the first occurrence.
            let mut seen_no_flags = false;
            for arg in configured.iter().chain(rest.iter()) {
                if arg == "--no-flags-enabled" {
                    if seen_no_flags {
                        continue;
                    }
                    seen_no_flags = true;
                }
                raw_args.push(CString::new(arg.as_str())?);
            }
        } else {
            for arg in entry.tool.args.iter().chain(extra_args.iter()) {
                raw_args.push(CString::new(arg.as_str())?);
            }
        }
    } else {
        for arg in &entry.tool.args {
            raw_args.push(CString::new(arg.as_str())?);
        }
    }

    let mut ptrs: Vec<*mut c_char> = raw_args.iter().map(|s| s.as_ptr() as *mut c_char).collect();
    let mut run = || unsafe { evi_luau_lsp_run(ptrs.len() as c_int, ptrs.as_mut_ptr()) };
    let code = if extra_args.first().is_some_and(|arg| arg == "analyze") {
        // Files are checked on all cores, see native/luau_analyze.cpp.
        unsafe { evi_luau_analyze_start() };
        parallel::alongside(
            || unsafe { evi_luau_analyze_work() },
            || {
                let code = run();
                let modules = unsafe { evi_luau_analyze_stop() };
                tracing::debug!(modules, "checked on all cores");
                code
            },
        )
    } else {
        run()
    };
    if code != 0 {
        return Err(ToolExitError {
            tool: "luau-lsp",
            code,
        }
        .into());
    }

    Ok(())
}

pub fn analyze_with_summaries(
    entry: &LuauLspConfig,
    sourcemap: Option<&Path>,
    src_dirs: &[PathBuf],
    extra_args: &[String],
    summaries: Option<&mut Vec<Summary>>,
) -> Result<()> {
    let mut args = vec!["analyze".to_string()];

    let has_definitions =
        has_flag(&entry.tool.args, "--definitions") || has_flag(extra_args, "--definitions");
    if !has_definitions {
        let defs_path = materialize_roblox_definitions()?;
        args.push(format!("--definitions={}", defs_path.display()));
    }

    let mut existing_ignores = explicit_ignore_globs(&entry.tool.args);
    existing_ignores.extend(explicit_ignore_globs(extra_args));
    for glob in resolved_ignores(&entry.settings) {
        if !existing_ignores.contains(&glob) {
            args.push(format!("--ignore={glob}"));
        }
    }

    if let Some(sourcemap) = sourcemap {
        args.push("--sourcemap".to_string());
        args.push(sourcemap.display().to_string());
    }
    if extra_args.is_empty() {
        for dir in src_dirs {
            args.push(dir.display().to_string());
        }
    } else {
        args.extend_from_slice(extra_args);
    }
    run_raw_with_summaries(entry, &args, "analyze", summaries)
}

/// Write the bundled Roblox type definitions to a temp cache file so
/// luau-lsp analyze works offline without requiring a separate download.
pub fn materialize_roblox_definitions() -> Result<PathBuf> {
    let cache_dir = std::env::temp_dir().join("evi-luau-defs");
    let defs_path = cache_dir.join("globalTypes.None.d.luau");
    let size = EMBEDDED_ROBLOX_DEFS.len() + crate::plugins::TYPES.len();

    let up_to_date = fs::metadata(&defs_path)
        .map(|meta| meta.len() == size as u64)
        .unwrap_or(false);

    if !up_to_date {
        fs::create_dir_all(&cache_dir)
            .with_context(|| format!("failed to create {}", cache_dir.display()))?;
        fs::write(
            &defs_path,
            [EMBEDDED_ROBLOX_DEFS, crate::plugins::TYPES].concat(),
        )
        .with_context(|| format!("failed to write {}", defs_path.display()))?;
    }

    Ok(defs_path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn extracts_and_normalizes_fflag_args() {
        let args = strings(&[
            "--ignore=**/Packages/**",
            "--flag:LuauSolverV2=true",
            "--base-luaurc=.luaurc",
            "--flag=LuauFoo=1",
            "--flag",
            "LuauBar=false",
            "--no-flags-enabled",
        ]);
        assert_eq!(
            fflag_args(&args),
            strings(&[
                "--flag:LuauSolverV2=true",
                "--flag:LuauFoo=1",
                "--flag:LuauBar=false",
                "--no-flags-enabled",
            ])
        );
        assert_eq!(
            fflag_pair("--flag:LuauSolverV2=true"),
            Some(("LuauSolverV2", "true"))
        );
        assert_eq!(fflag_pair("--flag:Broken"), None);
        assert_eq!(fflag_pair("--no-flags-enabled"), None);
    }

    #[test]
    fn resolves_default_and_overridden_fflags() {
        let mut config = LuauLspConfig::default();
        assert_eq!(
            resolved_fflags(&config),
            strings(&["--flag:LuauSolverV2=true"])
        );

        config.settings.solver = crate::config::LuauSolver::Old;
        assert_eq!(
            resolved_fflags(&config),
            strings(&["--flag:LuauSolverV2=false"])
        );

        config.settings.fflags.insert(
            "LuauSolverV2".to_string(),
            crate::config::FflagValue::Bool(true),
        );
        config
            .settings
            .fflags
            .insert("LuauExtra".to_string(), crate::config::FflagValue::Int(3));
        assert_eq!(
            resolved_fflags(&config),
            strings(&["--flag:LuauSolverV2=true", "--flag:LuauExtra=3"])
        );

        config.tool.args = strings(&["--flag:LuauSolverV2=false", "--no-flags-enabled"]);
        assert_eq!(
            resolved_fflags(&config),
            strings(&[
                "--flag:LuauSolverV2=false",
                "--flag:LuauExtra=3",
                "--no-flags-enabled",
            ])
        );
    }

    #[test]
    fn resolves_default_and_custom_ignores() {
        let mut config = AnalyzeConfig::default();
        assert_eq!(
            resolved_ignores(&config),
            strings(&[
                "**/Packages/**",
                "**/ServerPackages/**",
                "**/DevPackages/**",
            ])
        );

        config.ignore = strings(&["**/Packages/**", "**/Generated/**"]);
        assert_eq!(
            resolved_ignores(&config),
            strings(&[
                "**/Packages/**",
                "**/ServerPackages/**",
                "**/DevPackages/**",
                "**/Generated/**",
            ])
        );
    }

    #[test]
    fn base_luaurc_holds_the_settings() {
        let root = std::env::temp_dir().join("evi-luaurc-project");
        let src_dirs = vec![PathBuf::from("src")];
        let mut config = AnalyzeConfig::default();
        let types = crate::testing::jest::types_file().unwrap();
        let jest = types.display().to_string().replace('\\', "/");
        let path = resolved_base_luaurc(&config, &root, &src_dirs)
            .unwrap()
            .unwrap();
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            json!({ "languageMode": "strict", "aliases": { "JestGlobals": jest } }).to_string()
        );
        assert_eq!(
            resolved_base_luaurc(&config, Path::new("elsewhere"), &src_dirs).unwrap(),
            Some(path)
        );

        config = toml::from_str(
            "language_mode = \"nonstrict\"\nlint = { LocalUnused = false }\nlint_errors = true\n\
             globals = [\"shared2\"]\n\
             aliases = { lib = \"./src/lib\", game = \"@other\" }\n",
        )
        .unwrap();
        let luaurc: serde_json::Value =
            serde_json::from_str(&luaurc_contents(&config, &root, &src_dirs).unwrap()).unwrap();
        let lib = root.join("src/lib").display().to_string();
        assert_eq!(
            luaurc,
            json!({
                "languageMode": "nonstrict",
                "lint": { "LocalUnused": false },
                "lintErrors": true,
                "globals": ["shared2"],
                "aliases": { "lib": lib.replace('\\', "/"), "game": "@other", "JestGlobals": jest },
            })
        );
    }

    #[test]
    fn base_luaurc_can_be_a_file_or_nothing() {
        let resolve = |file: &str| {
            let config = AnalyzeConfig {
                base_luaurc: Some(PathBuf::from(file)),
                ..Default::default()
            };
            resolved_base_luaurc(&config, Path::new("game"), &[]).unwrap()
        };
        assert_eq!(resolve(""), None);
        assert_eq!(resolve("custom.luaurc"), Some("game/custom.luaurc".into()));
    }

    #[test]
    fn parses_luau_lsp_log_prefixes() {
        assert_eq!(
            parse_log_line("[INFO] Loading definitions file: @roblox"),
            Some((LogLevel::Debug, "Loading definitions file: @roblox"))
        );
        assert_eq!(
            parse_log_line("[WARN] client does not allow didChangeWatchedFiles"),
            Some((
                LogLevel::Debug,
                "client does not allow didChangeWatchedFiles"
            ))
        );
        assert_eq!(
            parse_log_line("[WARN] No definitions file provided by client"),
            Some((LogLevel::Warn, "No definitions file provided by client"))
        );
        assert_eq!(
            parse_log_line("[ERROR] boom"),
            Some((LogLevel::Error, "boom"))
        );
        assert_eq!(
            parse_log_line("[LOG] trace detail"),
            Some((LogLevel::Debug, "trace detail"))
        );
        assert_eq!(
            parse_log_line("warning: sourcemap ignored"),
            Some((LogLevel::Warn, "sourcemap ignored"))
        );
        assert_eq!(
            parse_log_line("Sourcemap parsing failed, sourcemap is not loaded: bad json"),
            Some((
                LogLevel::Error,
                "Sourcemap parsing failed, sourcemap is not loaded: bad json"
            ))
        );
        assert_eq!(parse_log_line("Usage: luau-lsp analyze [files...]"), None);
        let level = |line: &str| parse_diagnostic_line(line).map(|d| d.level);
        assert_eq!(
            level("/repo/src/a.luau [game/ReplicatedStorage/src/a](10,10): TypeError: bad type"),
            Some(LogLevel::Error)
        );
        assert_eq!(
            level("src/a.luau(4,2): SyntaxError: Expected identifier"),
            Some(LogLevel::Error)
        );
        assert_eq!(
            level("src/a.luau(4,2): LocalUnused: Variable 'x' is never used"),
            Some(LogLevel::Warn)
        );
        assert_eq!(
            level("src/a.luau:4.2-4.5: TypeError: mismatch"),
            Some(LogLevel::Error)
        );
        assert_eq!(
            level("foo.cpp(198): ASSERTION FAILED: ok"),
            Some(LogLevel::Error)
        );
    }

    #[test]
    fn parses_diagnostic_positions() {
        assert_eq!(
            parse_diagnostic_line(
                "/repo/src/a.luau [game/ReplicatedStorage/a]:3.7-3.11: LocalUnused: Variable 'x' is never used"
            ),
            Some(DiagnosticLine {
                name: "/repo/src/a.luau [game/ReplicatedStorage/a]",
                start: (3, Some(7)),
                end: Some((3, 11)),
                kind: "LocalUnused",
                message: "Variable 'x' is never used",
                level: LogLevel::Warn,
            })
        );
        let default = parse_diagnostic_line("src/a.luau(4,2): TypeError: a: b").unwrap();
        assert_eq!(default.name, "src/a.luau");
        assert_eq!(default.start, (4, Some(2)));
        assert_eq!(default.end, None);
        assert_eq!(default.message, "a: b");

        assert_eq!(
            real_path("/repo/src/a.luau [game/ReplicatedStorage/a]"),
            "/repo/src/a.luau"
        );
        assert_eq!(real_path("src/a.luau"), "src/a.luau");
    }

    #[test]
    fn splits_multiline_messages() {
        assert_eq!(
            split_message("Expected this to be\n\t'Partial<T>?'\nbut got\n\t'{}'"),
            (
                "Expected this to be 'Partial<T>?' but got '{}'".to_string(),
                None
            )
        );
        let long = format!("Type mismatch\n\t'{}'", "x".repeat(150));
        let (header, note) = split_message(&long);
        assert_eq!(header, "Type mismatch");
        assert_eq!(note, Some(format!("    '{}'", "x".repeat(150))));
    }

    #[test]
    fn renders_gnu_diagnostic_as_frame() {
        let dir = std::env::temp_dir().join(format!("evi-luau-frame-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.luau");
        fs::write(&file, "local x = 1\nlocal y: number = \"hi\"\n").unwrap();

        let line = format!(
            "{} [game/ReplicatedStorage/a]:2.19-2.22: TypeError: Type 'string' could not be converted into 'number'",
            file.display()
        );
        let parsed = parse_diagnostic_line(&line).unwrap();
        let mut reporter = Reporter::with_sink(false, |_| {});
        let diagnostic = build_diagnostic(&mut reporter, &parsed, parsed.message);
        let label = &diagnostic.labels[0];
        assert_eq!(
            &reporter.source(label.file_id)[label.range.clone()],
            "\"hi\""
        );
        assert_eq!(diagnostic.code.as_deref(), Some("TypeError"));
        assert_eq!(diagnostic.severity, Severity::Error);

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn buffers_multiline_diagnostics() {
        let mut pending = None;
        let first = "src/accounts.luau(28,32): TypeError: Expected this to be";
        assert_eq!(handle_log_line(&mut pending, first), None);
        assert_eq!(handle_log_line(&mut pending, "\t'Partial<T>?'"), None);
        assert_eq!(handle_log_line(&mut pending, "but got"), None);
        assert_eq!(handle_log_line(&mut pending, "\t'{}'"), None);

        let second = "src/observers.luau(122,21): TypeError: Expected 'T', got 'Instance'";
        let flushed = handle_log_line(&mut pending, second);
        assert_eq!(
            flushed,
            Some((
                LogLevel::Error,
                "src/accounts.luau(28,32): TypeError: Expected this to be\n\t'Partial<T>?'\nbut got\n\t'{}'"
                    .to_string()
            ))
        );
        assert_eq!(pending, Some((LogLevel::Error, second.to_string())));
    }
}
