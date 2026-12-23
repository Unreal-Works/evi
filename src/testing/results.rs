//! What the runner reports.

use std::collections::HashMap;
use std::fmt;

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
}

impl Results {
    pub fn passed(&self) -> bool {
        !self.files.iter().any(TestFile::failed)
    }

    pub fn tests(&self) -> impl Iterator<Item = &Test> {
        self.files.iter().flat_map(|file| &file.tests)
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
}
