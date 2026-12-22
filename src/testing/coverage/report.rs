//! Coverage reports in the formats of Istanbul, which Jest's own coverage uses.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use serde_json::{Value, json};

use crate::config::{CoverageConfig, CoverageReporter, CoverageThreshold};
use crate::testing::coverage::instrument::{Position, Span};
use crate::testing::coverage::{Coverage, FileCoverage};
use crate::testing::style::Style;

/// Covered and total counts of one metric.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Metric {
    pub covered: usize,
    pub total: usize,
}

impl Metric {
    fn of<'a>(hits: impl IntoIterator<Item = &'a u64>) -> Self {
        let mut metric = Self::default();
        for hits in hits {
            metric.total += 1;
            metric.covered += usize::from(*hits > 0);
        }
        metric
    }

    fn add(&mut self, other: Self) {
        self.covered += other.covered;
        self.total += other.total;
    }

    /// Percentage, cut to two decimals like Istanbul does. Nothing to cover
    /// counts as covered.
    pub fn percent(self) -> f64 {
        if self.total == 0 {
            return 100.0;
        }
        (self.covered * 10_000 / self.total) as f64 / 100.0
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Summary {
    pub statements: Metric,
    pub branches: Metric,
    pub functions: Metric,
    pub lines: Metric,
}

impl Summary {
    pub fn of(file: &FileCoverage) -> Self {
        Self {
            statements: Metric::of(&file.statements),
            branches: Metric::of(file.branches.iter().flatten()),
            functions: Metric::of(&file.functions),
            lines: Metric::of(file.lines().values()),
        }
    }

    pub fn total<'a>(files: impl IntoIterator<Item = &'a FileCoverage>) -> Self {
        let mut total = Self::default();
        for file in files {
            let file = Self::of(file);
            total.statements.add(file.statements);
            total.branches.add(file.branches);
            total.functions.add(file.functions);
            total.lines.add(file.lines);
        }
        total
    }

    fn metrics(&self) -> [(&'static str, Metric); 4] {
        [
            ("statements", self.statements),
            ("branches", self.branches),
            ("functions", self.functions),
            ("lines", self.lines),
        ]
    }

    fn to_json(self) -> Value {
        self.metrics()
            .into_iter()
            .map(|(name, metric)| {
                let value = json!({
                    "total": metric.total,
                    "covered": metric.covered,
                    "skipped": 0,
                    "pct": metric.percent(),
                });
                (name.to_string(), value)
            })
            .collect::<serde_json::Map<_, _>>()
            .into()
    }
}

/// Write every configured report. Terminal reports are returned as text.
pub fn write(coverage: &Coverage, config: &CoverageConfig, style: &Style) -> Result<String> {
    let mut terminal = String::new();
    for reporter in &config.reporters {
        let (name, contents) = match reporter {
            CoverageReporter::Text => {
                terminal.push_str(&text(coverage, style));
                continue;
            }
            CoverageReporter::TextSummary => {
                terminal.push_str(&text_summary(coverage));
                continue;
            }
            CoverageReporter::Lcov => ("lcov.info", lcov(coverage)),
            CoverageReporter::Json => ("coverage-final.json", pretty(&istanbul(coverage)?)?),
            CoverageReporter::JsonSummary => {
                ("coverage-summary.json", pretty(&json_summary(coverage)?)?)
            }
        };
        fs::create_dir_all(&config.directory)
            .with_context(|| format!("failed to create {}", config.directory.display()))?;
        let path = config.directory.join(name);
        fs::write(&path, contents)
            .with_context(|| format!("failed to write {}", path.display()))?;
        tracing::debug!(path = %path.display(), "wrote coverage report");
    }
    Ok(terminal)
}

/// Metrics below their threshold, as messages.
pub fn threshold_failures(coverage: &Coverage, threshold: &CoverageThreshold) -> Vec<String> {
    let minimums = [
        threshold.statements,
        threshold.branches,
        threshold.functions,
        threshold.lines,
    ];
    Summary::total(coverage.values())
        .metrics()
        .into_iter()
        .zip(minimums)
        .filter_map(|((name, metric), minimum)| {
            let minimum = minimum?;
            let percent = metric.percent();
            (percent < minimum).then(|| {
                format!("coverage for {name} ({percent}%) is below the threshold ({minimum}%)")
            })
        })
        .collect()
}

fn pretty(value: &Value) -> Result<String> {
    Ok(serde_json::to_string_pretty(value)? + "\n")
}

/// Uncovered lines as ranges. Lines that only miss a branch arm stand in when
/// every line was hit, as in Istanbul's table.
fn uncovered(file: &FileCoverage) -> String {
    let lines = file.lines();
    if lines.values().all(|hits| *hits > 0) {
        let mut partial: Vec<u32> = file
            .sites
            .branches
            .iter()
            .zip(&file.branches)
            .filter(|(_, hits)| hits.contains(&0))
            .filter_map(|(branch, _)| branch.arms.first())
            .map(|arm| arm.span.start.line + 1)
            .collect();
        partial.sort_unstable();
        partial.dedup();
        return partial
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
    }

    // A range spans lines without statements, but not covered ones.
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut open = false;
    for (line, hits) in lines {
        if hits > 0 {
            open = false;
        } else if open {
            if let Some(range) = ranges.last_mut() {
                range.1 = line;
            }
        } else {
            ranges.push((line, line));
            open = true;
        }
    }
    ranges
        .iter()
        .map(|(start, end)| {
            if start == end {
                start.to_string()
            } else {
                format!("{start}-{end}")
            }
        })
        .collect::<Vec<_>>()
        .join(",")
}

struct Row {
    name: String,
    summary: Summary,
    uncovered: String,
    /// Red for lines that never ran, yellow when only a branch is missing.
    uncovered_color: &'static str,
}

fn text(coverage: &Coverage, style: &Style) -> String {
    let mut rows = vec![Row {
        name: "All files".to_string(),
        summary: Summary::total(coverage.values()),
        uncovered: String::new(),
        uncovered_color: "31",
    }];
    let mut directories: BTreeMap<&str, Vec<(&str, &FileCoverage)>> = BTreeMap::new();
    for (path, file) in coverage {
        let (directory, name) = path.rsplit_once('/').unwrap_or((".", path));
        directories.entry(directory).or_default().push((name, file));
    }
    for (directory, files) in directories {
        rows.push(Row {
            name: format!(" {directory}"),
            summary: Summary::total(files.iter().map(|(_, file)| *file)),
            uncovered: String::new(),
            uncovered_color: "31",
        });
        rows.extend(files.into_iter().map(|(name, file)| Row {
            name: format!("  {name}"),
            summary: Summary::of(file),
            uncovered: uncovered(file),
            uncovered_color: if file.lines().values().any(|hits| *hits == 0) {
                "31"
            } else {
                "33"
            },
        }));
    }

    const UNCOVERED: &str = "Uncovered Line #s";
    /// Width of the columns between the name and the uncovered lines, and of
    /// the space around those.
    const OTHER_COLUMNS: usize = 45;
    let name_width = rows
        .iter()
        .map(|row| row.name.chars().count())
        .max()
        .unwrap_or(0);
    if let Some(columns) = style.columns {
        // A wrapped table is hard to read. The other reports have every line.
        let room = columns
            .saturating_sub(name_width + OTHER_COLUMNS)
            .max(UNCOVERED.len());
        for row in &mut rows {
            if row.uncovered.len() > room {
                row.uncovered.truncate(room - 3);
                let end = row.uncovered.rfind(',').map_or(0, |comma| comma + 1);
                row.uncovered.truncate(end);
                row.uncovered.push_str("...");
            }
        }
    }
    let uncovered_width = rows
        .iter()
        .map(|row| row.uncovered.len())
        .max()
        .unwrap_or(0)
        .max(UNCOVERED.len());
    let rule = format!(
        "{}|---------|----------|---------|---------|{}\n",
        "-".repeat(name_width + 1),
        "-".repeat(uncovered_width + 2)
    );

    let mut out = format!(
        " {} {}\n",
        style.paint("34", "%"),
        style.dim("Coverage report")
    );
    out.push_str(&rule);
    let _ = writeln!(
        out,
        "{:<name_width$} | % Stmts | % Branch | % Funcs | % Lines | {UNCOVERED}",
        "File"
    );
    out.push_str(&rule);
    for row in rows {
        let cell = |metric: Metric, width: usize| {
            paint(
                &format!("{:>width$}", metric.percent()),
                metric.percent(),
                style,
            )
        };
        let lowest = row
            .summary
            .metrics()
            .iter()
            .map(|(_, metric)| metric.percent())
            .fold(100.0, f64::min);
        let line = format!(
            "{} | {} | {} | {} | {} | {}",
            paint(&format!("{:<name_width$}", row.name), lowest, style),
            cell(row.summary.statements, 7),
            cell(row.summary.branches, 8),
            cell(row.summary.functions, 7),
            cell(row.summary.lines, 7),
            style.paint(row.uncovered_color, &row.uncovered)
        );
        let _ = writeln!(out, "{}", line.trim_end());
    }
    out.push_str(&rule);
    out
}

/// Istanbul's colors: green from 80%, yellow from 50%, red below.
fn paint(text: &str, percent: f64, style: &Style) -> String {
    match percent {
        percent if percent >= 80.0 => style.green(text),
        percent if percent >= 50.0 => style.yellow(text),
        _ => style.red(text),
    }
}

fn text_summary(coverage: &Coverage) -> String {
    let mut out = String::from("Coverage summary\n");
    for (name, metric) in Summary::total(coverage.values()).metrics() {
        let _ = writeln!(
            out,
            "  {name:<10} : {}% ({}/{})",
            metric.percent(),
            metric.covered,
            metric.total
        );
    }
    out
}

fn lcov(coverage: &Coverage) -> String {
    let mut out = String::new();
    for (path, file) in coverage {
        let _ = writeln!(out, "TN:\nSF:{path}");
        for function in &file.sites.functions {
            let line = function.span.start.line + 1;
            let _ = writeln!(out, "FN:{line},{}", function.name);
        }
        let summary = Summary::of(file);
        let _ = writeln!(
            out,
            "FNF:{}\nFNH:{}",
            summary.functions.total, summary.functions.covered
        );
        for (function, hits) in file.sites.functions.iter().zip(&file.functions) {
            let _ = writeln!(out, "FNDA:{hits},{}", function.name);
        }
        for (line, hits) in file.lines() {
            let _ = writeln!(out, "DA:{line},{hits}");
        }
        let _ = writeln!(
            out,
            "LF:{}\nLH:{}",
            summary.lines.total, summary.lines.covered
        );
        for (index, (branch, hits)) in file.sites.branches.iter().zip(&file.branches).enumerate() {
            let line = branch.arms.first().map_or(0, |arm| arm.span.start.line + 1);
            for (arm, hits) in hits.iter().enumerate() {
                let _ = writeln!(out, "BRDA:{line},{index},{arm},{hits}");
            }
        }
        let _ = writeln!(
            out,
            "BRF:{}\nBRH:{}\nend_of_record",
            summary.branches.total, summary.branches.covered
        );
    }
    out
}

fn absolute(path: &str) -> Result<String> {
    Ok(std::path::absolute(Path::new(path))?.display().to_string())
}

fn json_summary(coverage: &Coverage) -> Result<Value> {
    let mut files = serde_json::Map::new();
    files.insert(
        "total".to_string(),
        Summary::total(coverage.values()).to_json(),
    );
    for (path, file) in coverage {
        files.insert(absolute(path)?, Summary::of(file).to_json());
    }
    Ok(files.into())
}

/// Istanbul's own format, which its other reporters and tools read.
fn istanbul(coverage: &Coverage) -> Result<Value> {
    fn position(position: Position) -> Value {
        json!({ "line": position.line + 1, "column": position.column })
    }
    fn span(span: Span) -> Value {
        json!({ "start": position(span.start), "end": position(span.end) })
    }
    fn numbered<T: Into<Value>>(values: impl IntoIterator<Item = T>) -> Value {
        values
            .into_iter()
            .enumerate()
            .map(|(index, value)| (index.to_string(), value.into()))
            .collect::<serde_json::Map<_, _>>()
            .into()
    }

    let mut files = serde_json::Map::new();
    for (path, file) in coverage {
        let path = absolute(path)?;
        let sites = &file.sites;
        let branches = sites.branches.iter().map(|branch| {
            let loc = match (branch.arms.first(), branch.arms.last()) {
                (Some(first), Some(last)) => span(Span {
                    start: first.span.start,
                    end: last.span.end,
                }),
                _ => Value::Null,
            };
            json!({
                "line": branch.arms.first().map(|arm| arm.span.start.line + 1),
                "loc": loc,
                "type": branch.kind,
                "locations": branch.arms.iter().map(|arm| span(arm.span)).collect::<Vec<_>>(),
            })
        });
        let functions = sites.functions.iter().map(|function| {
            json!({
                "name": function.name,
                "line": function.span.start.line + 1,
                "decl": span(function.span),
                "loc": span(function.span),
            })
        });
        let value = json!({
            "path": path,
            "statementMap": numbered(sites.statements.iter().copied().map(span)),
            "fnMap": numbered(functions),
            "branchMap": numbered(branches),
            "s": numbered(file.statements.iter().copied()),
            "f": numbered(file.functions.iter().copied()),
            "b": numbered(file.branches.iter().cloned()),
        });
        files.insert(path, value);
    }
    Ok(files.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::coverage::Hits;
    use crate::testing::coverage::instrument::find_sites;
    use crate::testing::style::Style;
    use crate::testing::style::strip_ansi;

    /// `grade(80)` and `grade(40)` ran, so everything but the bonus was hit.
    fn sample() -> Coverage {
        let source = "\
local M = {}
function M.grade(score, bonus)
    if bonus then
        score += bonus
    end
    return if score >= 50 then \"pass\" else \"fail\"
end
return M
";
        let sites = find_sites(source).expect("sites");
        let hits = Hits {
            s: vec![1.0, 1.0, 1.0, 2.0, 2.0, 0.0],
            f: vec![2.0],
            b: vec![vec![0.0, 2.0], vec![1.0, 1.0]],
        };
        let file = FileCoverage::new(sites, &hits);
        Coverage::from([("src/shared/grade.luau".to_string(), file)])
    }

    #[test]
    fn summary_counts_each_metric() {
        let summary = Summary::total(sample().values());
        let metric = |covered, total| Metric { covered, total };
        assert_eq!(summary.statements, metric(5, 6));
        assert_eq!(summary.functions, metric(1, 1));
        assert_eq!(summary.branches, metric(3, 4));
        assert_eq!(summary.lines, metric(5, 6));
        assert_eq!(summary.statements.percent(), 83.33);
    }

    #[test]
    fn text_table_groups_by_directory() {
        let expected = " \
% Coverage report
-------------|---------|----------|---------|---------|-------------------
File         | % Stmts | % Branch | % Funcs | % Lines | Uncovered Line #s
-------------|---------|----------|---------|---------|-------------------
All files    |   83.33 |       75 |     100 |   83.33 |
 src/shared  |   83.33 |       75 |     100 |   83.33 |
  grade.luau |   83.33 |       75 |     100 |   83.33 | 4
-------------|---------|----------|---------|---------|-------------------
";
        let mut style = Style {
            color: false,
            columns: None,
        };
        assert_eq!(text(&sample(), &style), expected);
        style.columns = Some(80);
        assert_eq!(text(&sample(), &style), expected);
        style.color = true;
        assert_eq!(strip_ansi(&text(&sample(), &style)), expected);
    }

    #[test]
    fn text_table_fits_the_terminal() {
        let mut sample = sample();
        let file = sample.values_mut().next().unwrap();
        // Cover every other statement, for a long list of lines.
        file.sites.statements = (0..40)
            .map(|line| {
                let position = Position { line, column: 0 };
                Span {
                    start: position,
                    end: position,
                }
            })
            .collect();
        file.statements = (0..40).map(|line| line % 2).collect();
        let style = Style {
            color: false,
            columns: Some(80),
        };
        let table = text(&sample, &style);
        assert!(table.contains(" | 1,3,5,7,9,11,13,15,..."), "{table}");
        assert!(table.lines().all(|line| line.len() <= 80), "{table}");
    }

    #[test]
    fn lcov_lists_functions_lines_and_branches() {
        assert_eq!(
            lcov(&sample()),
            "TN:\nSF:src/shared/grade.luau\nFN:2,M.grade\nFNF:1\nFNH:1\nFNDA:2,M.grade\n\
             DA:1,1\nDA:2,1\nDA:3,2\nDA:4,0\nDA:6,2\nDA:8,1\nLF:6\nLH:5\n\
             BRDA:3,0,0,0\nBRDA:3,0,1,2\nBRDA:6,1,0,1\nBRDA:6,1,1,1\nBRF:4\nBRH:3\n\
             end_of_record\n"
        );
    }

    #[test]
    fn istanbul_json_uses_zero_based_columns() {
        let value = istanbul(&sample()).expect("json");
        let file = value.as_object().unwrap().values().next().unwrap();
        assert_eq!(
            file["statementMap"]["5"],
            json!({ "start": { "line": 4, "column": 8 }, "end": { "line": 4, "column": 22 } })
        );
        assert_eq!(file["s"]["5"], 0);
        assert_eq!(file["b"]["0"], json!([0, 2]));
        assert_eq!(file["fnMap"]["0"]["name"], "M.grade");
    }

    #[test]
    fn thresholds_name_what_fell_short() {
        let threshold = CoverageThreshold {
            statements: Some(80.0),
            branches: Some(90.0),
            ..CoverageThreshold::default()
        };
        assert_eq!(
            threshold_failures(&sample(), &threshold),
            ["coverage for branches (75%) is below the threshold (90%)"]
        );
    }
}
