//! Prints test results. The layout follows jest-roblox-cli's, which looks like
//! Vitest: the files first, then every failure with its code, then the totals.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs;
use std::io::{self, Write as _};
use std::time::Duration;

use crate::diagnostics::plural;
use crate::rustudio;
use crate::testing::highlight;
use crate::testing::results::{Results, Status, Test, TestFile};
use crate::testing::style::{Style, strip_ansi};

/// Lines of code to show above and below a failure.
const CONTEXT: usize = 2;

/// How long the parts of a run took.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    pub total: Duration,
    pub build: Duration,
    /// Rustudio, from its start to its exit. Includes the tests.
    pub rustudio: Duration,
    /// Number of Rustudio workers used.
    pub workers: usize,
}

/// Say what is about to run, since the first result can take a while.
pub fn print_header(coverage: bool) {
    let style = Style::stdout();
    let directory = std::env::current_dir()
        .map(|directory| directory.display().to_string())
        .unwrap_or_default();
    println!(
        "{} {} {}",
        style.run_badge(" RUN "),
        style.cyan(concat!("v", env!("CARGO_PKG_VERSION"))),
        style.gray(directory)
    );
    if coverage {
        println!("{}", style.dim("      Coverage enabled"));
    }
    println!();
    let _ = io::stdout().flush();
}

/// Print what the game wrote to the Output, as pairs of a level and a line.
pub fn print_game_output(lines: &[(String, String)]) {
    let style = Style::stdout();
    for (level, text) in lines {
        match level.as_str() {
            "error" => println!("{} {}", style.failed("ERROR"), style.red(text)),
            "warning" => println!("{} {}", style.pending(" WARN"), style.yellow(text)),
            _ => println!("{text}"),
        }
    }
}

/// Print each failure with its code, then the totals. The files are there already.
/// `names` maps the names Luau uses for modules in errors to their files.
pub fn print(results: &Results, names: &HashMap<String, String>, timing: Timing) {
    let style = Style::stdout();
    let _ = io::stdout().flush();
    if !results.passed() {
        eprint!(
            "\n{}",
            failures(results, &ModuleNames::new(names), &Style::stderr())
        );
    }
    println!("\n{}", totals(results, &style, timing));
}

/// A `describe` block, or the top level of a file.
#[derive(Default)]
struct Group<'a> {
    name: &'a str,
    items: Vec<Item<'a>>,
}

enum Item<'a> {
    Test(&'a Test),
    Group(Group<'a>),
}

impl<'a> Group<'a> {
    fn of(tests: &'a [Test]) -> Self {
        let mut root = Self::default();
        for test in tests {
            let mut group = &mut root;
            for ancestor in &test.ancestors {
                group = group.child(ancestor);
            }
            group.items.push(Item::Test(test));
        }
        root
    }

    fn child(&mut self, name: &'a str) -> &mut Self {
        let found = self
            .items
            .iter()
            .position(|item| matches!(item, Item::Group(group) if group.name == name));
        let index = found.unwrap_or_else(|| {
            self.items.push(Item::Group(Self {
                name,
                items: Vec::new(),
            }));
            self.items.len() - 1
        });
        match &mut self.items[index] {
            Item::Group(group) => group,
            Item::Test(_) => unreachable!("the index is that of a group"),
        }
    }

    fn count(&self, matches: fn(Status) -> bool) -> usize {
        self.items
            .iter()
            .map(|item| match item {
                Item::Test(test) => usize::from(matches(test.status)),
                Item::Group(group) => group.count(matches),
            })
            .sum()
    }

    fn write(&self, out: &mut String, style: &Style, depth: usize, every_test: bool) {
        let indent = "  ".repeat(depth);
        for item in &self.items {
            match item {
                Item::Test(test) => {
                    let _ = writeln!(out, " {indent}{}", test_line(test, style));
                }
                Item::Group(group) => {
                    let _ = writeln!(out, " {indent}{}", group.line(style, every_test));
                    if every_test || group.failed() {
                        group.write(out, style, depth + 1, every_test);
                    }
                }
            }
        }
    }

    fn failed(&self) -> bool {
        self.count(|status| status == Status::Failed) > 0
    }

    fn line(&self, style: &Style, every_test: bool) -> String {
        let name = one_line(self.name);
        if self.failed() {
            return style.red(format_args!("❯ {name}")) + " " + &self.counts(style, None);
        }
        if every_test {
            return name;
        }
        let mark = if self.count(|status| status == Status::Passed) > 0 {
            style.green("✓")
        } else {
            style.yellow("↓")
        };
        format!("{mark} {name} {}", self.counts(style, None))
    }

    /// `(6 tests | 3 failed - 57ms)`
    fn counts(&self, style: &Style, duration: Option<f64>) -> String {
        let mut out = style.dim(format_args!("({}", plural(self.count(|_| true), "test")));
        let failed = self.count(|status| status == Status::Failed);
        if failed > 0 {
            out += &style.dim(" | ");
            out += &style.failed(format_args!("{failed} failed"));
        }
        let skipped = self.count(Status::skipped);
        if skipped > 0 {
            out += &style.dim(" | ");
            out += &style.yellow(format_args!("{skipped} skipped"));
        }
        if let Some(duration) = duration.filter(|duration| *duration >= 1.0) {
            out += &style.dim(" - ");
            out += &style.duration(duration);
        }
        out + &style.dim(")")
    }
}

fn test_line(test: &Test, style: &Style) -> String {
    let title = one_line(&test.title);
    let mut line = match test.status {
        Status::Passed => format!("{} {}", style.green("✓"), style.dim(title)),
        Status::Failed => style.red(format_args!("× {title}")),
        Status::Todo => style.yellow(format_args!("□ {title}")),
        _ => style.yellow(format_args!("↓ {title}")),
    };
    if let Some(duration) = test.duration.filter(|duration| *duration >= 1.0) {
        line += " ";
        line += &style.duration(duration);
    }
    line
}

/// Titles can hold anything, but each gets one line.
pub fn one_line(title: &str) -> String {
    title.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A test file, and its tests if any of them failed or `every_test` is set.
pub fn listing(file: &TestFile, style: &Style, every_test: bool) -> String {
    let mut out = String::new();
    let tests = Group::of(&file.tests);
    let path = style.path(&file.path);
    let name = if file.error.is_some() {
        format!("{} {path}", style.red("✗"))
    } else if file.failed() {
        style.red(format_args!("❯ {}", file.path))
    } else if file.skipped() {
        format!("{} {path}", style.yellow("↓"))
    } else {
        format!("{} {path}", style.green("✓"))
    };
    let project = match &file.project {
        Some(project) if style.color => style.project_badge(format_args!(" {project} ")) + " ",
        Some(project) => format!("[{project}] "),
        None => String::new(),
    };
    let counts = if file.error.is_some() && file.tests.is_empty() {
        style.red("(could not run)")
    } else {
        tests.counts(style, file.duration)
    };
    let _ = writeln!(out, " {project}{name} {counts}");
    if every_test || file.failed() {
        tests.write(&mut out, style, 1, every_test);
    }
    out
}

/// The tests of a file that is still running.
pub fn listing_so_far(tests: &[Test], style: &Style) -> String {
    let mut out = String::new();
    Group::of(tests).write(&mut out, style, 1, true);
    out
}

fn failures(results: &Results, names: &ModuleNames, style: &Style) -> String {
    let broken = results.files.iter().filter(|file| file.error.is_some());
    let failed = |file: &'_ TestFile| {
        file.tests
            .iter()
            .filter(|test| test.status == Status::Failed)
            .count()
    };
    let (files, tests) = (
        broken.clone().count(),
        results.files.iter().map(failed).sum::<usize>(),
    );
    let mut out = String::new();
    let mut index = 0;
    let mut end = |out: &mut String| {
        index += 1;
        let _ = writeln!(out, "\n{}\n", style.failure_end(index, files + tests));
    };

    if files > 0 {
        let _ = writeln!(out, "{}\n", style.banner(&format!("Failed Files {files}")));
    }
    for file in broken {
        let _ = writeln!(
            out,
            "{} {}",
            style.fail_badge(" FAIL "),
            style.red(&file.path)
        );
        out.push_str(&style.dim("The file could not run, so none of its tests did.\n\n"));
        let message = file.error.as_deref().unwrap_or_default();
        Failure::parse(message, &file.path, names).write(&mut out, style);
        end(&mut out);
    }

    if tests > 0 {
        let _ = writeln!(out, "{}\n", style.banner(&format!("Failed Tests {tests}")));
    }
    for file in &results.files {
        for test in &file.tests {
            if test.status != Status::Failed {
                continue;
            }
            let mut title = file.path.clone();
            for part in test.ancestors.iter().chain([&test.title]) {
                let _ = write!(title, " > {}", one_line(part));
            }
            let _ = writeln!(out, "{} {}", style.fail_badge(" FAIL "), style.red(title));
            for (index, message) in test.failures.iter().enumerate() {
                if index > 0 {
                    out.push('\n');
                }
                Failure::parse(message, &file.path, names).write(&mut out, style);
            }
            end(&mut out);
        }
    }
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}

/// A place in one of the project's files.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Frame {
    path: String,
    line: usize,
    /// What Luau says after the line, such as `function half`.
    function: String,
}

/// A failure message, taken apart.
#[derive(Debug, PartialEq, Eq)]
struct Failure {
    /// The lines of the message, with Jest's colors if it wrote any.
    message: Vec<String>,
    /// The places whose code is worth showing: where the failure came from,
    /// and the line of the test that led there.
    code: Vec<Frame>,
    /// The other places in the stack trace.
    trace: Vec<Frame>,
}

impl Failure {
    fn parse(message: &str, test_file: &str, names: &ModuleNames) -> Self {
        let text = names.to_files(message);
        let mut lines = Vec::new();
        let mut frames = Vec::new();
        for line in text.lines() {
            let plain = strip_ansi(line);
            let plain = plain.trim();
            if is_package_frame(plain) || plain == "● Test suite failed to run" {
                continue;
            }
            match parse_frame(plain) {
                Some(frame) if names.is_file(&frame.path) => frames.push(frame),
                _ => lines.push(line.trim_end().to_string()),
            }
        }
        let mut message = dedent(&lines);

        // Luau puts the place of an error in front of its message.
        if let Some(first) = message.first_mut() {
            let (prefix, mut rest) = match first.strip_prefix("Error: ") {
                Some(rest) => ("Error: ", rest),
                None => ("", first.as_str()),
            };
            let mut origins = Vec::new();
            while let Some((place, after)) = rest.split_once(": ") {
                match parse_frame(place) {
                    Some(frame) if names.is_file(&frame.path) => origins.push(frame),
                    Some(frame) if is_package(&frame.path) => {}
                    _ => break,
                }
                rest = after;
            }
            *first = format!("{prefix}{rest}");
            frames.splice(0..0, origins);
        }
        if frames.is_empty() {
            frames.extend(mentioned_place(&message, names));
        }

        let mut unique: Vec<Frame> = Vec::new();
        for frame in frames {
            if !unique
                .iter()
                .any(|known| (&known.path, known.line) == (&frame.path, frame.line))
            {
                unique.push(frame);
            }
        }
        let in_test = unique.iter().position(|frame| frame.path == test_file);
        let mut code = Vec::new();
        let mut trace = Vec::new();
        for (index, frame) in unique.into_iter().enumerate() {
            if index == 0 || Some(index) == in_test {
                code.push(frame);
            } else {
                trace.push(frame);
            }
        }
        Self {
            message,
            code,
            trace,
        }
    }

    fn write(&self, out: &mut String, style: &Style) {
        let has_colors = self.message.iter().any(|line| line.contains('\x1b'));
        for (index, line) in self.message.iter().enumerate() {
            let line = &usual_colors(line);
            let line = if !style.color {
                strip_ansi(line)
            } else if index == 0 {
                heading(line, style)
            } else if has_colors {
                line.clone()
            } else {
                color_diff(line, style)
            };
            let _ = writeln!(out, "{line}");
        }
        let mut trace: Vec<&Frame> = Vec::new();
        for frame in &self.code {
            match fs::read_to_string(&frame.path) {
                Ok(source) => {
                    let _ = write!(out, "\n{}", snippet(&source, frame, style));
                }
                Err(_) => trace.push(frame),
            }
        }
        trace.extend(&self.trace);
        if !trace.is_empty() {
            out.push('\n');
        }
        for frame in trace {
            let text = format!(" ❯ {}:{} {}", frame.path, frame.line, frame.function);
            let _ = writeln!(out, "{}", style.dim(text.trim_end()));
        }
    }
}

/// Jest marks up snapshots in magenta and teal on light backgrounds, which are
/// hard to read in a dark terminal. Give them the colors of other diffs.
fn usual_colors(line: &str) -> String {
    [
        ("\x1b[38;5;90m\x1b[48;5;225m", "\x1b[32m"),
        ("\x1b[38;5;23m\x1b[48;5;195m", "\x1b[31m"),
        ("\x1b[49m\x1b[39m", "\x1b[39m"),
    ]
    .iter()
    .fold(line.to_string(), |line, (from, to)| line.replace(from, to))
}

fn heading(line: &str, style: &Style) -> String {
    let (label, rest) = match line.strip_prefix("Error:") {
        Some(rest) => (style.failed("Error:"), rest),
        None => (String::new(), line),
    };
    // Jest colors the words of its own messages to match the diff below them.
    let rest = if rest.contains('\x1b') {
        rest.to_string()
    } else {
        style.red(rest)
    };
    label + &rest
}

/// Color a line of a diff, for a Jest that leaves that out.
fn color_diff(line: &str, style: &Style) -> String {
    if line.starts_with("- ") {
        return style.green(line);
    }
    if line.starts_with("+ ") {
        return style.red(line);
    }
    match line.split_once(": ") {
        Some((label, value)) if label.starts_with("Expected") => {
            format!("{label}: {}", style.green(value))
        }
        Some((label, value)) if label.starts_with("Received") => {
            format!("{label}: {}", style.red(value))
        }
        _ => line.to_string(),
    }
}

/// The code around a place, with a mark at its line.
fn snippet(source: &str, frame: &Frame, style: &Style) -> String {
    let mut out = style.cyan(format_args!(" ❯ {}:{}", frame.path, frame.line)) + "\n";
    let plain: Vec<&str> = source.lines().collect();
    if frame.line > plain.len() {
        return out;
    }
    let mut start = frame.line.saturating_sub(CONTEXT).max(1);
    let mut end = (frame.line + CONTEXT).min(plain.len());
    while start < frame.line && plain[start - 1].trim().is_empty() {
        start += 1;
    }
    while end > frame.line && plain[end - 1].trim().is_empty() {
        end -= 1;
    }
    let indent = plain[start - 1..end]
        .iter()
        .filter(|line| !line.trim().is_empty())
        .map(|line| line.len() - line.trim_start_matches([' ', '\t']).len())
        .min()
        .unwrap_or(0);
    let highlighted = style.color.then(|| highlight::lines(source));
    let digits = end.to_string().len();
    for number in start..=end {
        let code = match &highlighted {
            Some(lines) => lines.get(number - 1).map_or("", String::as_str),
            None => plain[number - 1],
        };
        let code = without_indent(code, indent).replace('\t', "    ");
        let (mark, number) = if number == frame.line {
            (
                style.failed(">"),
                style.bold(format_args!("{number:>digits$}")),
            )
        } else {
            (
                " ".to_string(),
                style.gray(format_args!("{number:>digits$}")),
            )
        };
        let line = format!("   {mark} {number} {} {code}", style.gray("|"));
        let _ = writeln!(out, "{}", line.trim_end());
    }
    out
}

/// `line` without its first `count` characters of indentation. Those may come
/// after color codes, as they do in a long comment.
fn without_indent(line: &str, count: usize) -> String {
    let mut left = count;
    let mut out = String::with_capacity(line.len());
    let mut in_code = false;
    for c in line.chars() {
        if in_code || c == '\x1b' {
            in_code = !c.is_ascii_alphabetic();
        } else if left > 0 && matches!(c, ' ' | '\t') {
            left -= 1;
            continue;
        } else {
            left = 0;
        }
        out.push(c);
    }
    out
}

fn dedent(lines: &[String]) -> Vec<String> {
    let blank = |line: &&String| strip_ansi(line).trim().is_empty();
    let start = lines.iter().take_while(blank).count();
    let end = lines.len() - lines[start..].iter().rev().take_while(blank).count();
    let lines = &lines[start..end];
    let indent = lines
        .iter()
        .filter(|line| !blank(line))
        .map(|line| {
            let plain = strip_ansi(line);
            plain.len() - plain.trim_start_matches(' ').len()
        })
        .min()
        .unwrap_or(0);
    lines
        .iter()
        .map(|line| without_indent(line, indent))
        .collect()
}

fn row(label: &str, value: String, style: &Style) -> String {
    format!("{}  {value}", style.dim(format_args!("{label:>11}")))
}

/// `2 failed | 5 passed (7)`. The total is left out while nobody knows it.
fn counts(counts: &[(usize, &str)], total: Option<usize>, style: &Style) -> String {
    let mut parts: Vec<String> = counts
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, word)| {
            let text = format!("{count} {word}");
            match *word {
                "failed" => style.failed(text),
                "passed" | "written" | "updated" => style.passed(text),
                _ => style.pending(text),
            }
        })
        .collect();
    if parts.is_empty() {
        parts.push(style.dim("none"));
    }
    let mut out = parts.join(" | ");
    if let Some(total) = total {
        out += " ";
        out += &style.dim(format_args!("({total})"));
    }
    out
}

/// How many files and tests ended in which way.
#[derive(Debug, Default, Clone)]
pub struct Tally {
    files: [usize; 3],
    tests: [usize; 4],
}

impl Tally {
    pub fn add_file(&mut self, file: &TestFile) {
        let index = if file.failed() {
            0
        } else if file.skipped() {
            2
        } else {
            1
        };
        self.files[index] += 1;
        self.add_tests(&file.tests);
    }

    pub fn add_tests<'a>(&mut self, tests: impl IntoIterator<Item = &'a Test>) {
        for test in tests {
            let index = match test.status {
                Status::Failed => 0,
                Status::Passed => 1,
                Status::Todo => 3,
                Status::Skipped | Status::Pending | Status::Disabled => 2,
            };
            self.tests[index] += 1;
        }
    }

    /// `file_total` is the number of files that there are, if known.
    fn rows(
        &self,
        file_total: Option<usize>,
        test_total: Option<usize>,
        style: &Style,
    ) -> [String; 2] {
        let [failed, passed, skipped] = self.files;
        let files = [(failed, "failed"), (passed, "passed"), (skipped, "skipped")];
        let [failed, passed, skipped, todo] = self.tests;
        let tests = [
            (failed, "failed"),
            (passed, "passed"),
            (skipped, "skipped"),
            (todo, "todo"),
        ];
        [
            row("Test Files", counts(&files, file_total, style), style),
            row("Tests", counts(&tests, test_total, style), style),
        ]
    }

    /// The totals of a run that isn't over.
    pub fn so_far(&self, file_total: Option<usize>, time: Duration, style: &Style) -> Vec<String> {
        let mut rows = self.rows(file_total, None, style).to_vec();
        rows.push(row("Duration", rough_seconds(time), style));
        rows
    }
}

fn totals(results: &Results, style: &Style, timing: Timing) -> String {
    let mut rows = Vec::new();
    let snapshots = &results.snapshots;
    let snapshot_counts = [
        (snapshots.unmatched as usize, "failed"),
        (snapshots.obsolete as usize, "obsolete"),
        (snapshots.removed as usize, "removed"),
        (snapshots.updated as usize, "updated"),
        (snapshots.added as usize, "written"),
        (snapshots.matched as usize, "passed"),
    ];
    let snapshot_total: usize = snapshot_counts.iter().map(|(count, _)| count).sum();
    if snapshot_total > 0 {
        let counts = counts(&snapshot_counts, Some(snapshot_total), style);
        rows.push(row("Snapshots", counts, style));
    }

    let files = &results.files;
    let mut tally = Tally::default();
    for file in files {
        tally.add_file(file);
    }
    rows.extend(tally.rows(Some(files.len()), Some(results.tests().count()), style));

    let in_tests = files.iter().filter_map(|file| file.duration).sum::<f64>() / 1000.0;
    let in_tests = Duration::try_from_secs_f64(in_tests).unwrap_or_default();
    let mut phases = vec![
        format!("build {}", seconds(timing.build)),
        format!(
            "rustudio {}",
            seconds(if timing.workers > 1 {
                timing.rustudio
            } else {
                timing.rustudio.saturating_sub(in_tests)
            })
        ),
        format!("tests {}", seconds(in_tests)),
    ];
    if timing.workers > 1 {
        phases.push(format!("{} workers", timing.workers));
    }
    let phases = phases.join(", ");
    rows.push(row(
        "Duration",
        format!(
            "{} {}",
            seconds(timing.total),
            style.dim(format_args!("({phases})"))
        ),
        style,
    ));

    let mut out = rows.join("\n");
    if snapshots.unmatched > 0 {
        out += "\n\n";
        out += &style.dim("  Check the change, or run evi test -u to update the snapshots.");
    }
    out
}

fn seconds(time: Duration) -> String {
    if time < Duration::from_secs(1) {
        format!("{}ms", time.as_millis())
    } else {
        format!("{:.2}s", time.as_secs_f32())
    }
}

/// For a time that is still going on.
pub fn rough_seconds(time: Duration) -> String {
    format!("{:.1}s", time.as_secs_f32())
}

/// Turns module names in error messages into file paths.
struct ModuleNames<'a> {
    /// Longest first, so that no name is taken for part of another.
    names: Vec<(&'a str, &'a str)>,
}

impl<'a> ModuleNames<'a> {
    fn new(names: &'a HashMap<String, String>) -> Self {
        let mut names: Vec<_> = names
            .iter()
            .map(|(name, path)| (name.as_str(), path.as_str()))
            .collect();
        names.sort_by_key(|(name, _)| (std::cmp::Reverse(name.len()), *name));
        Self { names }
    }

    /// Replace every `Name:line` with `path:line`.
    fn to_files(&self, message: &str) -> String {
        let mut out = String::with_capacity(message.len());
        let mut rest = message;
        while let Some(colon) = rest.find(':') {
            let (before, after) = rest.split_at(colon);
            let is_line = after[1..].starts_with(|c: char| c.is_ascii_digit());
            let name = is_line
                .then(|| {
                    self.names
                        .iter()
                        .find(|(name, _)| ends_with_name(before, name))
                })
                .flatten();
            match name {
                Some((name, path)) => {
                    out.push_str(&before[..before.len() - name.len()]);
                    out.push_str(path);
                }
                None => out.push_str(before),
            }
            out.push(':');
            rest = &after[1..];
        }
        out.push_str(rest);
        out
    }

    fn is_file(&self, path: &str) -> bool {
        self.names.iter().any(|(_, known)| *known == path)
    }
}

fn ends_with_name(text: &str, name: &str) -> bool {
    text.strip_suffix(name).is_some_and(|before| {
        !before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.'))
    })
}

/// Read `module:12` or `module:12 function name`.
fn parse_frame(line: &str) -> Option<Frame> {
    let (path, rest) = line.split_once(':')?;
    let digits = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (number, function) = rest.split_at(digits);
    let line = number.parse().ok().filter(|line| *line > 0)?;
    let is_end = function.is_empty() || function.starts_with(' ');
    (is_end && !path.is_empty()).then(|| Frame {
        path: path.to_string(),
        line,
        function: function.trim().to_string(),
    })
}

/// The first `path:line` of the project anywhere in a message.
fn mentioned_place(message: &[String], names: &ModuleNames) -> Option<Frame> {
    message.iter().find_map(|line| {
        strip_ansi(line)
            .split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '"' | '\''))
            .find_map(|word| {
                let mut parts = word.splitn(3, ':');
                let path = parts.next()?.to_string();
                let line = parts.next()?.parse().ok().filter(|line| *line > 0)?;
                names.is_file(&path).then(|| Frame {
                    path,
                    line,
                    function: String::new(),
                })
            })
    })
}

/// Whether a line of a stack trace is inside Jest, one of its packages or
/// evi's runner.
fn is_package_frame(line: &str) -> bool {
    parse_frame(line.trim()).is_some_and(|frame| is_package(&frame.path))
}

fn is_package(module: &str) -> bool {
    module == rustudio::HARNESS
        || !module.contains(char::is_whitespace)
            && (module.contains("._Index.") || module.contains(".node_modules."))
}

/// Jest wraps `print` and `warn` in mocks, so Rustudio names the mock as the
/// place that every line comes from. Leave that out.
pub fn clean_output(text: &str) -> String {
    match text.rsplit_once("  —  ") {
        Some((line, origin)) if is_package_frame(origin) => line.to_string(),
        _ => text.to_string(),
    }
}

/// Whether a line of the Output comes from Jest or the runner because Roblox
/// stopped a test that didn't yield. Threads that the project started itself
/// don't count.
pub fn is_stopped_test(text: &str) -> bool {
    let text = strip_ansi(text);
    // Jest's own time limit for the test still runs out.
    if text.contains("Unhandled Promise rejection") {
        return text.contains("Exceeded timeout of") && text.contains("callAsyncCircusFn");
    }
    text.contains("Script timeout: exhausted allowed execution time")
        && text
            .lines()
            .filter_map(|line| line.trim().strip_prefix("Script '")?.split_once('\''))
            .all(|(script, _)| is_package(script))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::results::Report;

    const PLAIN: Style = Style {
        color: false,
        columns: Some(40),
    };
    const COLOR: Style = Style {
        color: true,
        columns: Some(40),
    };

    fn names() -> HashMap<String, String> {
        HashMap::from([
            (
                "ReplicatedStorage.Shared.Hello".to_string(),
                "src/shared/Hello.luau".to_string(),
            ),
            (
                "ReplicatedStorage.Shared.Hello.spec".to_string(),
                "src/shared/Hello.spec.luau".to_string(),
            ),
        ])
    }

    fn results() -> Results {
        let report: Report = serde_json::from_str(
            r#"{ "results": {
                "files": [
                    { "path": "src/shared/Hello.spec.luau", "duration": 12.4, "tests": [
                        { "ancestors": ["Hello", "greet"], "title": "greets", "status": "passed", "duration": 0 },
                        { "ancestors": ["Hello", "greet"], "title": "shouts\nloudly", "status": "failed", "duration": 3.2,
                          "failures": ["Error: boom\nReplicatedStorage.Shared.Hello.spec:9"] },
                        { "ancestors": ["Hello", "wave"], "title": "waves", "status": "passed" },
                        { "ancestors": [], "title": "later", "status": "todo", "failures": [] }
                    ] },
                    { "path": "src/shared/Broken.spec.luau", "error": "syntax error", "tests": [] },
                    { "path": "Fine.spec.luau", "project": "checks", "duration": 400, "tests": [
                        { "title": "works", "status": "passed" }
                    ] },
                    { "path": "Off.spec.luau", "tests": [{ "title": "rests", "status": "pending" }] }
                ],
                "snapshots": { "unmatched": 1, "matched": 2 }
            } }"#,
        )
        .expect("report");
        match report {
            Report::Results(results) => results,
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn listing_opens_up_only_what_failed() {
        let listing = |every_test| -> String {
            let files = results().files;
            files
                .iter()
                .map(|file| listing(file, &PLAIN, every_test))
                .collect()
        };
        assert_eq!(
            listing(false),
            " ❯ src/shared/Hello.spec.luau (4 tests | 1 failed - 12ms)
   ❯ Hello (3 tests | 1 failed)
     ❯ greet (2 tests | 1 failed)
       ✓ greets
       × shouts loudly 3ms
     ✓ wave (1 test)
   □ later
 ✗ src/shared/Broken.spec.luau (could not run)
 [checks] ✓ Fine.spec.luau (1 test - 400ms)
 ↓ Off.spec.luau (1 test | 1 skipped)
"
        );
        let verbose = listing(true);
        assert!(verbose.contains("     wave\n       ✓ waves\n"), "{verbose}");
        assert!(verbose.contains("\n   ✓ works\n"), "{verbose}");
    }

    #[test]
    fn color_changes_nothing_but_color() {
        let results = results();
        let names = names();
        let names = ModuleNames::new(&names);
        let timing = Timing {
            total: Duration::from_millis(1500),
            build: Duration::from_millis(200),
            rustudio: Duration::from_millis(1000),
            workers: 1,
        };
        assert_eq!(
            strip_ansi(&failures(&results, &names, &COLOR)),
            failures(&results, &names, &PLAIN)
        );
        assert_eq!(
            strip_ansi(&totals(&results, &COLOR, timing)),
            totals(&results, &PLAIN, timing)
        );
        assert_eq!(
            totals(&results, &PLAIN, timing),
            "  Snapshots  1 failed | 2 passed (3)
 Test Files  2 failed | 1 passed | 1 skipped (4)
      Tests  1 failed | 3 passed | 1 skipped | 1 todo (6)
   Duration  1.50s (build 200ms, rustudio 587ms, tests 412ms)

  Check the change, or run evi test -u to update the snapshots."
        );
    }

    #[test]
    fn failures_name_the_file_and_test() {
        let names = names();
        let text = failures(&results(), &ModuleNames::new(&names), &PLAIN);
        for part in [
            " Failed Files 1 ",
            " FAIL  src/shared/Broken.spec.luau\n",
            "\nsyntax error\n",
            "[1/2]",
            " Failed Tests 1 ",
            " FAIL  src/shared/Hello.spec.luau > Hello > greet > shouts loudly\nError: boom\n",
            // There is no such file here, so only its place can be shown.
            "\n ❯ src/shared/Hello.spec.luau:9\n",
            "[2/2]",
        ] {
            assert!(text.contains(part), "missing {part:?} in\n{text}");
        }
    }

    #[test]
    fn module_names_become_file_paths() {
        let names = names();
        let names = ModuleNames::new(&names);
        assert_eq!(
            names.to_files(
                "at ReplicatedStorage.Shared.Hello.spec:9: x\nMyReplicatedStorage.Shared.Hello:1 a:b"
            ),
            "at src/shared/Hello.spec.luau:9: x\nMyReplicatedStorage.Shared.Hello:1 a:b"
        );
    }

    fn frame(path: &str, line: usize, function: &str) -> Frame {
        Frame {
            path: path.to_string(),
            line,
            function: function.to_string(),
        }
    }

    #[test]
    fn failures_show_where_they_began_and_the_test() {
        let names = names();
        let names = ModuleNames::new(&names);
        let (module, spec) = ("src/shared/Hello.luau", "src/shared/Hello.spec.luau");
        let message = "Error: ReplicatedStorage.Shared.Hello:4: bad argument: name\n\
                       ReplicatedStorage.Shared.Hello:4 function greet\n\
                       ReplicatedStorage.Shared.Hello:12\n\
                       ReplicatedStorage.Shared.Hello.spec:9\n\
                       ReplicatedStorage.Shared.Hello.spec:2";
        assert_eq!(
            Failure::parse(message, spec, &names),
            Failure {
                message: vec!["Error: bad argument: name".to_string()],
                code: vec![frame(module, 4, ""), frame(spec, 9, "")],
                trace: vec![frame(module, 12, ""), frame(spec, 2, "")],
            }
        );

        let mentioned = Failure::parse("Error: see (src/shared/Hello.luau:7)", spec, &names);
        assert_eq!(mentioned.code, [frame(module, 7, "")]);
        assert_eq!(mentioned.message, ["Error: see (src/shared/Hello.luau:7)"]);
        assert!(
            Failure::parse("nothing:12 here", spec, &names)
                .code
                .is_empty()
        );
    }

    #[test]
    fn jests_own_frames_are_left_out() {
        let names = names();
        let names = ModuleNames::new(&names);
        let message = "  \x1b[1m● \x1b[22mTest suite failed to run\n\n    \
             ReplicatedStorage.Jest._Index.JestRuntime:1190: Shop is not a valid member\n\n      \
             \x1b[2mReplicatedStorage.Jest._Index.JestRuntime:1190 function requireModule\x1b[22m\n      \
             ReplicatedStorage.Jest._Index.Promise:187\n      ReplicatedStorage.Shared.Hello:1\n";
        let failure = Failure::parse(message, "src/shared/Other.spec.luau", &names);
        assert_eq!(failure.message, ["Shop is not a valid member"]);
        assert_eq!(failure.code, [frame("src/shared/Hello.luau", 1, "")]);
        assert_eq!(
            clean_output("[Server] a  —  b  —  ReplicatedStorage.Jest._Index.JestMock:489"),
            "[Server] a  —  b"
        );
        let own = "[Server] a  —  ReplicatedStorage.Shared.Hello:4";
        assert_eq!(clean_output(own), own);
    }

    #[test]
    fn snippets_mark_the_line_and_drop_shared_indentation() {
        let source =
            "local a = 1\n\n\tif a then\n\t\t--[[ long\n\t\tcomment ]]\n\tend\n\nreturn a\n";
        assert_eq!(
            snippet(source, &frame("a.luau", 4, ""), &PLAIN),
            " ❯ a.luau:4\n     3 | if a then\n   > 4 |     --[[ long\n     \
             5 |     comment ]]\n     6 | end\n"
        );
        assert_eq!(
            snippet(source, &frame("a.luau", 99, ""), &PLAIN),
            " ❯ a.luau:99\n"
        );
        for line in 1..=8 {
            let frame = frame("a.luau", line, "");
            assert_eq!(
                strip_ansi(&snippet(source, &frame, &COLOR)),
                snippet(source, &frame, &PLAIN)
            );
        }
    }

    #[test]
    fn diffs_get_colors_when_jest_leaves_them_out() {
        assert_eq!(color_diff("- 2", &COLOR), "\x1b[32m- 2\x1b[0m");
        assert_eq!(color_diff("+ 3", &COLOR), "\x1b[31m+ 3\x1b[0m");
        assert_eq!(
            color_diff("Expected substring: \"a: b\"", &COLOR),
            "Expected substring: \x1b[32m\"a: b\"\x1b[0m"
        );
        assert_eq!(color_diff("  same", &COLOR), "  same");
        assert_eq!(
            usual_colors("\x1b[38;5;90m\x1b[48;5;225m- a\x1b[49m\x1b[39m"),
            "\x1b[32m- a\x1b[39m"
        );
    }

    #[test]
    fn only_timeouts_of_the_tests_themselves_are_left_out() {
        let timeout = |script: &str| {
            format!(
                "[Server] Script timeout: exhausted allowed execution time\n    Stack Begin\n    \
                 Script '{script}', Line 178 - function runExecutor\n    Stack End"
            )
        };
        assert!(is_stopped_test(&timeout(
            "ReplicatedStorage.Jest._Index.Promise"
        )));
        assert!(is_stopped_test(&timeout("harness")));
        assert!(!is_stopped_test(&timeout("ReplicatedStorage.Shared.Shop")));
        assert!(!is_stopped_test("[Server] Unhandled Promise rejection: no"));
    }
}
