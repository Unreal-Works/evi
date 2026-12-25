//! What the runner reports.

use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::time::Instant;

use serde::Deserialize;

use crate::testing::coverage::Hits;

/// The value the runner ends the test place with.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Report {
    Results(Results),
    /// Jest itself could not run.
    Error(String),
    /// The run took longer than it may.
    TimedOut(Running),
}

/// What Jest was busy with.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Running {
    /// Missing until Jest gets to its first file.
    pub file: Option<String>,
    /// The titles of the test, or those around a hook and which one it is.
    /// Missing while the file loads.
    pub test: Option<Vec<String>>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Results {
    pub files: Vec<TestFile>,
    pub snapshots: Snapshots,
    /// Snapshot files to write, by path.
    #[serde(deserialize_with = "map_or_empty")]
    pub written: HashMap<String, String>,
    /// Snapshot files to delete.
    pub removed: Vec<String>,
    #[serde(deserialize_with = "map_or_empty")]
    pub coverage: HashMap<String, Hits>,
}

/// Roblox encodes an empty table as `[]` whether it stands for a list or a map.
fn map_or_empty<'de, D, T>(deserializer: D) -> Result<HashMap<String, T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum MapOrEmpty<T> {
        Map(HashMap<String, T>),
        Empty([(); 0]),
    }
    Ok(match Option::<MapOrEmpty<T>>::deserialize(deserializer)? {
        Some(MapOrEmpty::Map(map)) => map,
        Some(MapOrEmpty::Empty([])) | None => HashMap::new(),
    })
}

#[derive(Debug, Deserialize)]
pub struct TestFile {
    pub path: String,
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub tests: Vec<Test>,
    /// Which of the run's marks came before and after the file, for its real time.
    /// Only set on a simulated clock.
    #[serde(default)]
    pub marks: Option<(usize, usize)>,
    /// Set when the file was split between workers.
    #[serde(default)]
    pub snapshots: Option<SnapshotPart>,
}

/// What one of several workers with the same test file did to its snapshot file.
#[derive(Debug, Default, Deserialize)]
pub struct SnapshotPart {
    pub path: String,
    /// Names of the snapshots that are new or different.
    pub changed: Vec<String>,
    /// Names of those that none of the worker's tests used.
    pub unchecked: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct Test {
    #[serde(default)]
    pub ancestors: Vec<String>,
    pub title: String,
    pub status: Status,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub failures: Vec<String>,
    /// Which of the file's tests this is. Only set for files in `test.split`, like
    /// the name of the block that it belongs to.
    #[serde(default)]
    pub index: Option<usize>,
    #[serde(default)]
    pub block: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Passed,
    Failed,
    Skipped,
    Pending,
    Todo,
    Disabled,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Snapshots {
    pub added: u32,
    pub updated: u32,
    pub matched: u32,
    pub unmatched: u32,
    pub obsolete: u32,
    pub removed: u32,
}

impl fmt::Display for Running {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let Some(file) = &self.file else {
            return f.write_str("Jest was still looking for tests");
        };
        f.write_str(file)?;
        let Some(test) = &self.test else {
            return f.write_str(" was still loading");
        };
        for title in test {
            write!(f, " > {title}")?;
        }
        f.write_str(" was still running")
    }
}

impl Status {
    /// Whether the test was left out on purpose.
    pub fn skipped(self) -> bool {
        matches!(self, Self::Skipped | Self::Pending | Self::Disabled)
    }
}

impl TestFile {
    pub fn failed(&self) -> bool {
        self.error.is_some() || self.tests.iter().any(|test| test.status == Status::Failed)
    }

    /// Whether the file has tests and none of them were meant to run.
    pub fn skipped(&self) -> bool {
        !self.failed()
            && !self.tests.is_empty()
            && self.tests.iter().all(|test| test.status != Status::Passed)
    }

    fn in_tests(&self) -> f64 {
        self.tests.iter().filter_map(|test| test.duration).sum()
    }

    /// Milliseconds spent on everything but the tests, such as `beforeAll`.
    pub fn setup(&self) -> f64 {
        (self.duration.unwrap_or_default() - self.in_tests()).max(0.0)
    }

    /// Milliseconds that each block took. Empty for a file outside `test.split`.
    pub fn blocks(&self) -> BTreeMap<String, f64> {
        let mut blocks = BTreeMap::new();
        for test in &self.tests {
            if let Some(block) = &test.block {
                *blocks.entry(block.clone()).or_default() += test.duration.unwrap_or_default();
            }
        }
        blocks
    }

    /// Add what another worker ran of the same file.
    fn join(&mut self, other: TestFile) {
        let setup = self.setup().max(other.setup());
        self.tests.extend(other.tests);
        self.tests.sort_by_key(|test| test.index);
        self.duration = Some(setup + self.in_tests());
        self.error = match (self.error.take(), other.error) {
            (Some(error), Some(more)) if !error.contains(&more) => Some(format!("{error}\n{more}")),
            (error, more) => error.or(more),
        };
    }
}

/// How Jest starts each snapshot in its files.
const SNAPSHOT_START: &str = "\nexports[ [=[";
const SNAPSHOT_NAME_END: &str = "]=] ] = ";
const SNAPSHOTS_END: &str = "\nreturn exports\n";

/// A snapshot file, as Jest writes it.
struct SnapshotFile<'a> {
    header: &'a str,
    snapshots: BTreeMap<&'a str, &'a str>,
}

impl<'a> SnapshotFile<'a> {
    fn parse(text: &'a str) -> Option<Self> {
        let mut parts = text.strip_suffix(SNAPSHOTS_END)?.split(SNAPSHOT_START);
        Some(Self {
            header: parts.next()?,
            snapshots: parts
                .map(|part| part.split_once(SNAPSHOT_NAME_END))
                .collect::<Option<_>>()?,
        })
    }

    fn print(&self) -> String {
        let mut names: Vec<_> = self.snapshots.keys().copied().collect();
        names.sort_by(|a, b| natural_order(a, b));
        let mut text = self.header.to_string();
        for name in names {
            text += SNAPSHOT_START;
            text += name;
            text += SNAPSHOT_NAME_END;
            text += self.snapshots[name];
        }
        text + SNAPSHOTS_END
    }
}

/// The order that Jest has the snapshots of a file in: by name, with `2` before `10`.
fn natural_order(a: &str, b: &str) -> Ordering {
    // Puts the length of each number in front of it.
    fn key(name: &str) -> String {
        let mut key = String::with_capacity(name.len() + 3);
        let mut rest = name;
        while let Some(start) = rest.find(|c: char| c.is_ascii_digit()) {
            let digits = &rest[start..];
            let end = digits
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(digits.len());
            key += &rest[..start];
            key += &format!("{end:03}{}", &digits[..end]);
            rest = &digits[end..];
        }
        key + rest
    }
    key(a).cmp(&key(b)).then_with(|| a.cmp(b))
}

/// Put together the snapshot file that several workers had, from the text that each
/// one would have written. Returns the number of obsolete snapshots, and the new text
/// if there is something to change. That is empty when no snapshots are left.
///
/// Nothing is obsolete unless the parts are `complete`: the missing tests may need it.
fn join_snapshots(
    parts: &[(SnapshotPart, Option<String>)],
    complete: bool,
    update: bool,
) -> Option<(u32, Option<String>)> {
    // All of them have to agree that a snapshot is obsolete.
    let mut obsolete: HashSet<&str> = parts
        .first()?
        .0
        .unchecked
        .iter()
        .map(String::as_str)
        .collect();
    if !complete {
        obsolete.clear();
    }
    for (part, _) in &parts[1..] {
        obsolete.retain(|name| part.unchecked.iter().any(|other| other == name));
    }

    let mut joined: Option<SnapshotFile> = None;
    for (part, text) in parts {
        let Some(text) = text else {
            continue;
        };
        let file = SnapshotFile::parse(text)?;
        if let Some(joined) = &mut joined {
            for name in &part.changed {
                let (name, snapshot) = file.snapshots.get_key_value(name.as_str())?;
                joined.snapshots.insert(name, snapshot);
            }
        } else {
            joined = Some(file);
        }
    }
    let changed = parts.iter().any(|(part, _)| !part.changed.is_empty());
    let text = joined
        .filter(|_| changed || (update && !obsolete.is_empty()))
        .map(|mut file| {
            if update {
                file.snapshots.retain(|name, _| !obsolete.contains(name));
            }
            if file.snapshots.is_empty() {
                String::new()
            } else {
                file.print()
            }
        });
    Some((obsolete.len() as u32, text))
}

impl Results {
    pub fn passed(&self) -> bool {
        !self.files.iter().any(TestFile::failed)
    }

    /// Replace the times of a run on a simulated clock with about how long everything
    /// really took. `marks` is when evi saw each of the marks.
    pub fn use_real_time(&mut self, marks: &BTreeMap<usize, Instant>) {
        for file in &mut self.files {
            let times = file
                .marks
                .and_then(|(start, end)| Some((marks.get(&start)?, marks.get(&end)?)));
            let (Some(simulated), Some((start, end))) = (file.duration, times) else {
                continue;
            };
            let real = end.duration_since(*start).as_secs_f64() * 1000.0;
            file.duration = Some(real);
            for test in &mut file.tests {
                test.duration = test.duration.map(|time| time * real / simulated.max(1.0));
            }
        }
    }

    pub fn tests(&self) -> impl Iterator<Item = &Test> {
        self.files.iter().flat_map(|file| &file.tests)
    }

    /// Combine results from several parallel workers into one deterministic report.
    /// `update` is whether the run rewrites snapshots. What went wrong is added to
    /// `problems`, which already has those of workers without results.
    pub fn merge(
        parts: Vec<Results>,
        order: &HashMap<String, usize>,
        update: bool,
        problems: &mut Vec<String>,
    ) -> Self {
        let mut merged = Self::default();
        let mut removed_seen = HashSet::new();
        let mut files: BTreeMap<(String, Option<String>), TestFile> = BTreeMap::new();
        let mut split: BTreeMap<_, Vec<(SnapshotPart, Option<String>)>> = BTreeMap::new();

        for mut part in parts {
            for mut file in part.files {
                let key = (file.path.clone(), file.project.clone());
                if let Some(snapshots) = file.snapshots.take() {
                    let text = part.written.remove(&snapshots.path);
                    split
                        .entry(key.clone())
                        .or_default()
                        .push((snapshots, text));
                }
                if let Some(known) = files.get_mut(&key) {
                    known.join(file);
                } else {
                    files.insert(key, file);
                }
            }
            merged.snapshots.added += part.snapshots.added;
            merged.snapshots.updated += part.snapshots.updated;
            merged.snapshots.matched += part.snapshots.matched;
            merged.snapshots.unmatched += part.snapshots.unmatched;
            merged.snapshots.obsolete += part.snapshots.obsolete;
            merged.snapshots.removed += part.snapshots.removed;
            merged.written.extend(part.written);
            for path in part.removed {
                if removed_seen.insert(path.clone()) {
                    merged.removed.push(path);
                }
            }
            for (path, hits) in part.coverage {
                merge_hits(merged.coverage.entry(path).or_default(), hits);
            }
        }

        let all_ran = problems.is_empty();
        for (key, parts) in split {
            let path = parts[0].0.path.clone();
            let complete = all_ran && files[&key].error.is_none();
            let Some((obsolete, text)) = join_snapshots(&parts, complete, update) else {
                problems.push(format!(
                    "evi can't read the snapshots that Jest wrote for {path}. Leave {} out of \
                     test.split",
                    key.0
                ));
                continue;
            };
            if let Some(text) = text {
                if text.is_empty() {
                    merged.snapshots.removed += 1;
                    merged.removed.push(path);
                    continue;
                }
                merged.written.insert(path, text);
            }
            merged.snapshots.obsolete += obsolete;
        }

        merged.files = files.into_values().collect();
        let rank = |file: &TestFile| order.get(&file.path).copied().unwrap_or(usize::MAX);
        merged.files.sort_by_key(rank);
        merged
    }
}

fn merge_hits(target: &mut Hits, other: Hits) {
    add_counts(&mut target.s, &other.s);
    add_counts(&mut target.f, &other.f);
    if target.b.len() < other.b.len() {
        target.b.resize_with(other.b.len(), Vec::new);
    }
    for (slot, arms) in target.b.iter_mut().zip(other.b.iter()) {
        add_counts(slot, arms);
    }
}

fn add_counts(target: &mut Vec<f64>, other: &[f64]) {
    if target.len() < other.len() {
        target.resize(other.len(), 0.0);
    }
    for (slot, count) in target.iter_mut().zip(other.iter()) {
        *slot += *count;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_that_cannot_load_fails_the_run() {
        let report: Report = serde_json::from_str(
            r#"{ "results": {
                "files": [
                    { "path": "a.spec.luau", "tests": [{ "title": "later", "status": "todo" }] },
                    { "path": "b.spec.luau", "error": "syntax error", "tests": [] }
                ],
                "written": [], "removed": [],
                "coverage": { "a": { "s": [1, 0], "f": [], "b": [] } }
            } }"#,
        )
        .expect("report");
        let Report::Results(mut results) = report else {
            panic!("unexpected {report:?}");
        };
        assert!(!results.passed());
        assert!(results.files[0].skipped());
        results.files.pop();
        assert!(results.passed());
    }

    #[test]
    fn a_run_that_takes_too_long_names_what_it_was_at() {
        // Roblox encodes an empty table as a list.
        for (running, expected) in [
            ("[]", "Jest was still looking for tests"),
            (
                r#"{ "file": "a.spec.luau" }"#,
                "a.spec.luau was still loading",
            ),
            (
                r#"{ "file": "a.spec.luau", "test": ["a loop", "ends"] }"#,
                "a.spec.luau > a loop > ends was still running",
            ),
        ] {
            let report = serde_json::from_str(&format!(r#"{{ "timedOut": {running} }}"#));
            let Ok(Report::TimedOut(running)) = report else {
                panic!("unexpected {report:?}");
            };
            assert_eq!(running.to_string(), expected);
        }
    }

    #[test]
    fn merges_parallel_worker_results_deterministically() {
        let a: Report = serde_json::from_str(
            r#"{ "results": {
                "files": [{ "path": "src/b.spec.luau", "tests": [{ "title": "b", "status": "passed" }] }],
                "snapshots": { "matched": 2, "added": 1 },
                "written": { "src/__snapshots__/b.spec.snap.luau": "b" },
                "removed": ["src/__snapshots__/old.snap.luau"],
                "coverage": { "src/lib.luau": { "s": [1, 0], "f": [1], "b": [[1, 0]] } }
            } }"#,
        )
        .unwrap();
        let b: Report = serde_json::from_str(
            r#"{ "results": {
                "files": [{ "path": "src/a.spec.luau", "tests": [{ "title": "a", "status": "passed" }] }],
                "snapshots": { "matched": 1, "updated": 1 },
                "written": { "src/__snapshots__/a.spec.snap.luau": "a" },
                "removed": ["src/__snapshots__/old.snap.luau"],
                "coverage": { "src/lib.luau": { "s": [2, 3], "f": [0], "b": [[0, 2]] } }
            } }"#,
        )
        .unwrap();
        let (Report::Results(a), Report::Results(b)) = (a, b) else {
            panic!("expected results");
        };
        let order = HashMap::from([
            ("src/a.spec.luau".to_string(), 0),
            ("src/b.spec.luau".to_string(), 1),
        ]);
        let merged = Results::merge(vec![a, b], &order, false, &mut Vec::new());
        let paths: Vec<_> = merged.files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["src/a.spec.luau", "src/b.spec.luau"]);
        assert_eq!(merged.snapshots.matched, 3);
        assert_eq!(merged.snapshots.added, 1);
        assert_eq!(merged.snapshots.updated, 1);
        assert_eq!(merged.written.len(), 2);
        assert_eq!(merged.removed, ["src/__snapshots__/old.snap.luau"]);
        let cov = &merged.coverage["src/lib.luau"];
        assert_eq!(cov.s, [3.0, 3.0]);
        assert_eq!(cov.f, [1.0]);
        assert_eq!(cov.b, [[1.0, 2.0]]);
    }

    #[test]
    fn snapshots_from_an_incomplete_run_are_not_obsolete() {
        let text = |names: &[&str]| {
            let snapshots: String = names
                .iter()
                .map(|name| format!("\nexports[ [=[{name}]=] ] = [=[\n1]=]\n"))
                .collect();
            format!("-- Jest\nlocal exports = {{}}{snapshots}\nreturn exports\n")
        };
        let part = |changed: &[&str], unchecked: &[&str]| SnapshotPart {
            path: String::new(),
            changed: changed.iter().map(|name| name.to_string()).collect(),
            unchecked: unchecked.iter().map(|name| name.to_string()).collect(),
        };
        let parts = [
            (
                part(&["a 10"], &["b 1", "old 1"]),
                Some(text(&["a 2", "a 10", "b 1", "old 1"])),
            ),
            (
                part(&[], &["a 2", "old 1"]),
                Some(text(&["a 2", "b 1", "old 1"])),
            ),
        ];
        assert_eq!(
            join_snapshots(&parts, true, true),
            Some((1, Some(text(&["a 2", "a 10", "b 1"]))))
        );
        assert_eq!(
            join_snapshots(&parts, false, true),
            Some((0, Some(text(&["a 2", "a 10", "b 1", "old 1"]))))
        );
        // Without a change, the file stays as it is.
        assert_eq!(join_snapshots(&parts[1..], true, false), Some((2, None)));
    }
}
