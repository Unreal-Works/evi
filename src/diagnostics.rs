//! Shared code-frame renderer so every tool (selene, luau-lsp, stylua, ...)
//! reports problems in the same selene-style format:
//!
//! ```text
//! error[TypeError]: Type 'string' could not be converted into 'number'
//!   ┌─ src/shared/Hello.luau:4:12
//!   │
//! 4 │     return "Hello from " .. name
//!   │            ^^^^^^^^^^^^^^^^^^^^^
//! ```

use std::collections::HashMap;
use std::fs;
use std::io::{self, IsTerminal, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};

use codespan_reporting::files::{Files, SimpleFiles};
use codespan_reporting::term::termcolor::Buffer;
use codespan_reporting::term::{self, Config as TermConfig};

pub use codespan_reporting::diagnostic::{Diagnostic, Label, Severity};

use crate::tools::ToolExitError;

pub type FileId = usize;

/// Where rendered diagnostics are written.
pub type Sink = fn(&[u8]);

fn write_stderr(bytes: &[u8]) {
    let mut stderr = io::stderr().lock();
    let _ = stderr.write_all(bytes);
    let _ = stderr.flush();
}

/// Whether stderr should receive ANSI colors. Must be called before stderr is
/// redirected (as luau-lsp does), since a pipe is never a terminal.
pub fn stderr_supports_color() -> bool {
    if std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty()) {
        return false;
    }
    if std::env::var_os("CLICOLOR_FORCE").is_some_and(|v| !v.is_empty() && v != "0") {
        return true;
    }
    io::stderr().is_terminal()
}

/// Render a path relative to the working directory when it lives under it, so
/// every tool prints the same short path for the same file.
pub fn display_path(path: &Path) -> String {
    let relative = std::env::current_dir()
        .ok()
        .and_then(|cwd| path.strip_prefix(&cwd).ok().map(Path::to_path_buf))
        .unwrap_or_else(|| path.to_path_buf());
    let relative = relative.strip_prefix(".").unwrap_or(&relative);
    relative.display().to_string()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    pub tool: &'static str,
    pub errors: usize,
    pub warnings: usize,
    pub files: Option<usize>,
}

impl Summary {
    pub fn is_empty(&self) -> bool {
        self.errors == 0 && self.warnings == 0
    }

    pub fn severity(&self) -> Severity {
        if self.errors > 0 {
            Severity::Error
        } else {
            Severity::Warning
        }
    }

    pub fn message(&self) -> String {
        let mut parts = Vec::new();
        if self.errors > 0 {
            parts.push(plural(self.errors, "error"));
        }
        if self.warnings > 0 {
            parts.push(plural(self.warnings, "warning"));
        }
        let mut message = format!("{} found {}", self.tool, parts.join(" and "));
        if let Some(files) = self.files {
            message.push_str(&format!(" in {}", plural(files, "file")));
        }
        message
    }
}

pub struct Reporter {
    files: SimpleFiles<String, String>,
    by_path: HashMap<PathBuf, Option<FileId>>,
    color: bool,
    sink: Sink,
    config: TermConfig,
    errors: usize,
    warnings: usize,
}

impl Reporter {
    /// Reporter that writes to the process's stderr.
    pub fn stderr() -> Self {
        Self::with_sink(stderr_supports_color(), write_stderr)
    }

    pub fn with_sink(color: bool, sink: Sink) -> Self {
        Self {
            files: SimpleFiles::new(),
            by_path: HashMap::new(),
            color,
            sink,
            config: TermConfig::default(),
            errors: 0,
            warnings: 0,
        }
    }

    /// Register in-memory source for a path, reusing the existing id if the
    /// path was already added.
    pub fn add_file(&mut self, path: &Path, source: String) -> FileId {
        if let Some(Some(id)) = self.by_path.get(path) {
            return *id;
        }
        let id = self.files.add(display_path(path), source);
        self.by_path.insert(path.to_path_buf(), Some(id));
        id
    }

    /// Read a file from disk (cached), returning `None` if it can't be read.
    pub fn load_file(&mut self, path: &Path) -> Option<FileId> {
        if let Some(cached) = self.by_path.get(path) {
            return *cached;
        }
        let id = fs::read_to_string(path)
            .ok()
            .map(|source| self.files.add(display_path(path), source));
        self.by_path.insert(path.to_path_buf(), id);
        id
    }

    pub fn source(&self, id: FileId) -> &str {
        self.files
            .get(id)
            .map(|f| f.source().as_str())
            .unwrap_or("")
    }

    /// Byte range of a 0-based line, excluding its trailing newline.
    pub fn line_range(&self, id: FileId, line: usize) -> Option<Range<usize>> {
        let range = self.files.line_range(id, line).ok()?;
        let text = &self.source(id)[range.clone()];
        let trimmed = text.trim_end_matches(['\n', '\r']).len();
        Some(range.start..range.start + trimmed)
    }

    /// Byte offset of a 0-based line and 0-based byte column, clamped to the line.
    pub fn offset(&self, id: FileId, line: usize, column: usize) -> Option<usize> {
        let range = self.line_range(id, line)?;
        Some((range.start + column).min(range.end))
    }

    pub fn emit(&mut self, diagnostic: &Diagnostic<FileId>) {
        match diagnostic.severity {
            Severity::Bug | Severity::Error => self.errors += 1,
            Severity::Warning => self.warnings += 1,
            Severity::Note | Severity::Help => {}
        }
        self.render(diagnostic);
    }

    fn render(&self, diagnostic: &Diagnostic<FileId>) {
        let mut buffer = if self.color {
            Buffer::ansi()
        } else {
            Buffer::no_color()
        };
        if term::emit(&mut buffer, &self.config, &self.files, diagnostic).is_ok() {
            (self.sink)(buffer.as_slice());
        }
    }

    pub fn summary(&self, tool: &'static str, files: Option<usize>) -> Summary {
        Summary {
            tool,
            errors: self.errors,
            warnings: self.warnings,
            files,
        }
    }

    /// Record the summary into `out` when deferring output, or print it now.
    pub fn record_summary(
        &self,
        tool: &'static str,
        files: Option<usize>,
        out: Option<&mut Vec<Summary>>,
    ) {
        let summary = self.summary(tool, files);
        if summary.is_empty() {
            match files {
                Some(files) => tracing::debug!(tool, files, "no issues found"),
                None => tracing::debug!(tool, "no issues found"),
            }
            return;
        }

        match out {
            Some(out) => out.push(summary),
            None => {
                self.render(&Diagnostic::new(summary.severity()).with_message(summary.message()))
            }
        }
    }

    /// Print or defer the summary and turn any errors into a non-zero exit.
    pub fn finish_with(
        &self,
        tool: &'static str,
        files: Option<usize>,
        out: Option<&mut Vec<Summary>>,
    ) -> anyhow::Result<()> {
        self.record_summary(tool, files, out);
        if self.errors > 0 {
            return Err(ToolExitError { tool, code: 1 }.into());
        }
        Ok(())
    }
}

/// Print a standalone summary line in the diagnostic style.
pub fn emit_summary(summary: &Summary) {
    if summary.is_empty() {
        return;
    }
    emit_message(summary.severity(), summary.message());
}

/// Print a standalone message (no code frame) in the diagnostic style.
pub fn emit_message(severity: Severity, message: impl Into<String>) {
    Reporter::stderr().render(&Diagnostic::new(severity).with_message(message));
}

pub fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("{count} {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

/// Convert a full_moon parse error (used by both selene and stylua) into a
/// diagnostic for an already-registered file.
pub fn parse_error(file: FileId, error: &full_moon::Error) -> Diagnostic<FileId> {
    let (start, end) = error.range();
    let start = start.bytes();
    let end = end.bytes().max(start);
    Diagnostic::error()
        .with_code("parse_error")
        .with_message(error.error_message().into_owned())
        .with_labels(vec![Label::primary(file, start..end)])
}

/// Expand an empty range to cover the identifier-like token at `start`, or a
/// single character, so carets are always visible.
pub fn widen_empty_range(source: &str, range: Range<usize>) -> Range<usize> {
    if range.end > range.start {
        return range;
    }
    let start = range.start.min(source.len());
    let rest = &source[start..];
    let word = rest
        .char_indices()
        .find(|(_, c)| !(c.is_alphanumeric() || *c == '_'))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    let len = if word > 0 {
        word
    } else {
        rest.chars()
            .next()
            .filter(|c| *c != '\n' && *c != '\r')
            .map(char::len_utf8)
            .unwrap_or(0)
    };
    start..start + len
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static OUTPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

    fn capture(bytes: &[u8]) {
        OUTPUT.lock().unwrap().extend_from_slice(bytes);
    }

    #[test]
    fn renders_frames_and_summary() {
        OUTPUT.lock().unwrap().clear();
        let mut reporter = Reporter::with_sink(false, capture);
        let file = reporter.add_file(Path::new("src/a.luau"), "local x = 1\nprint(y)\n".into());
        let start = reporter.offset(file, 1, 6).unwrap();
        reporter.emit(
            &Diagnostic::warning()
                .with_code("undefined_variable")
                .with_message("`y` is not defined")
                .with_labels(vec![Label::primary(file, start..start + 1)]),
        );
        reporter.record_summary("selene", Some(1), None);

        let out = String::from_utf8(OUTPUT.lock().unwrap().clone()).unwrap();
        assert!(
            out.contains("warning[undefined_variable]: `y` is not defined"),
            "{out}"
        );
        assert!(out.contains("src/a.luau:2:7"), "{out}");
        assert!(
            out.contains("warning: selene found 1 warning in 1 file"),
            "{out}"
        );
        assert_eq!(reporter.warnings, 1);
        assert_eq!(reporter.errors, 0);
    }

    #[test]
    fn defers_summary_into_vec() {
        OUTPUT.lock().unwrap().clear();
        let mut reporter = Reporter::with_sink(false, capture);
        let file = reporter.add_file(Path::new("src/a.luau"), "local x = 1\n".into());
        reporter.emit(
            &Diagnostic::error()
                .with_code("broken")
                .with_message("bad code")
                .with_labels(vec![Label::primary(file, 0..5)]),
        );
        let mut summaries = Vec::new();
        let res = reporter.finish_with("stylua", Some(2), Some(&mut summaries));
        assert!(res.is_err());
        let out = String::from_utf8(OUTPUT.lock().unwrap().clone()).unwrap();
        assert!(!out.contains("stylua found"), "{out}");
        assert_eq!(
            summaries,
            vec![Summary {
                tool: "stylua",
                errors: 1,
                warnings: 0,
                files: Some(2),
            }]
        );
        assert_eq!(summaries[0].message(), "stylua found 1 error in 2 files");
    }

    #[test]
    fn widens_empty_ranges() {
        let src = "local value = 1\n";
        assert_eq!(widen_empty_range(src, 6..6), 6..11);
        assert_eq!(widen_empty_range(src, 12..12), 12..13);
        assert_eq!(widen_empty_range(src, 15..15), 15..15);
        assert_eq!(widen_empty_range(src, 0..5), 0..5);
    }
}
