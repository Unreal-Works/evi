//! Remembers how long each test file takes, so that parallel workers can get
//! equal shares of the time.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::cache;
use crate::testing::place::{self, Place};
use crate::testing::results::Results;

/// Milliseconds that each test file of a project took, by path.
///
/// They stay on this machine, outside the project. Without them, such as on a
/// fresh CI runner, the size of a file has to do.
pub struct Times {
    path: PathBuf,
    saved: Saved,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    files: BTreeMap<String, f64>,
    /// More about the files in `test.split`.
    split: BTreeMap<String, SplitFile>,
}

/// Where the time in a test file goes, in milliseconds.
#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SplitFile {
    /// The tests or `describe` blocks to share out, by name.
    pub blocks: BTreeMap<String, f64>,
    /// Everything else, such as `beforeAll`. Each worker with one of the blocks
    /// does that too.
    pub setup: f64,
}

/// Below this, starting another Rustudio takes longer than the tests.
const MIN_SPLIT_TIME: f64 = 2000.0;

impl Times {
    /// What is known about the project in the current directory. Counting
    /// coverage slows down some files more than others, so those runs have
    /// times of their own. So do those on a simulated clock, where waiting takes less
    /// time. Until there are some, the others are better than nothing.
    pub fn load(coverage: bool, simulated: bool) -> Self {
        let kind = if coverage { "test/coverage" } else { "test" };
        let real = cache::project_file(kind);
        if !simulated {
            return Self::at(real);
        }
        let times = Self::at(cache::project_file(&format!("{kind}/simulated")));
        if times.saved.files.is_empty() {
            return Self {
                path: times.path,
                ..Self::at(real)
            };
        }
        times
    }

    fn at(path: PathBuf) -> Self {
        let mut saved: Saved = cache::read(&path);
        let valid = |time: &f64| time.is_finite() && *time >= 0.0;
        saved.files.retain(|_, time| valid(time));
        saved
            .split
            .retain(|_, file| valid(&file.setup) && file.blocks.values().all(valid));
        Self { path, saved }
    }

    pub fn files(&self) -> &BTreeMap<String, f64> {
        &self.saved.files
    }

    /// The blocks of a test file, if sharing them can save time.
    pub fn split(&self, path: &str) -> SplitFile {
        self.saved
            .split
            .get(path)
            .filter(|file| {
                file.blocks.len() > 1 && file.blocks.values().sum::<f64>() >= MIN_SPLIT_TIME
            })
            .cloned()
            .unwrap_or_default()
    }

    /// Milliseconds to expect for each byte of a test file that has no time yet.
    pub fn per_byte(&self, place: &Place) -> f64 {
        let (time, bytes) = self
            .saved
            .files
            .iter()
            .filter_map(|(path, time)| {
                let id = place.file(path)?;
                Some((time, place::source(place.get(id)).len()))
            })
            .fold((0.0, 0), |(time, bytes), (t, b)| (time + t, bytes + b));
        // Any other number gives the same shares when it's all there is.
        if time > 0.0 && bytes > 0 {
            time / bytes as f64
        } else {
            1.0
        }
    }

    /// Take over the times of a run that ran whole files. A test that failed can
    /// have ended early, so its file keeps the old time.
    pub fn update(&mut self, results: &Results, place: &Place) {
        let mut changed = false;
        for file in &results.files {
            let Some(time) = file.duration.filter(|_| !file.failed()) else {
                continue;
            };
            changed |= keep(&mut self.saved.files, &file.path, time);

            let blocks = file.blocks();
            if blocks.is_empty() {
                changed |= self.saved.split.remove(&file.path).is_some();
                continue;
            }
            let known = self.saved.split.entry(file.path.clone()).or_default();
            if !near(known.setup, file.setup()) {
                known.setup = file.setup().round();
                changed = true;
            }
            let count = known.blocks.len();
            known.blocks.retain(|name, _| blocks.contains_key(name));
            changed |= known.blocks.len() != count;
            for (name, time) in blocks {
                changed |= keep(&mut known.blocks, &name, time);
            }
        }
        let known = self.saved.files.len();
        self.saved
            .files
            .retain(|path, _| place.file(path).is_some());
        self.saved
            .split
            .retain(|path, _| place.file(path).is_some());
        if !changed && self.saved.files.len() == known {
            return;
        }
        // The next run works without them.
        if let Err(err) = cache::write(&self.path, &self.saved) {
            tracing::debug!("couldn't remember the test times: {err:#}");
        }
    }
}

/// Remember a time, and return whether that changed anything.
fn keep(times: &mut BTreeMap<String, f64>, name: &str, time: f64) -> bool {
    if times.get(name).is_some_and(|old| near(*old, time)) {
        return false;
    }
    times.insert(name.to_string(), time.round());
    true
}

/// Whether two times are close enough to keep the old one. Otherwise files
/// would move between workers on every run, along with any problem that comes
/// from which tests run together.
fn near(old: f64, new: f64) -> bool {
    (old - new).abs() <= (old * 0.3).max(100.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::results::TestFile;

    fn results(files: &[(&str, f64, Option<&str>)]) -> Results {
        Results {
            files: files
                .iter()
                .map(|(path, duration, error)| TestFile {
                    path: path.to_string(),
                    project: None,
                    error: error.map(str::to_string),
                    duration: Some(*duration),
                    tests: Vec::new(),
                    marks: None,
                    snapshots: None,
                })
                .collect(),
            ..Results::default()
        }
    }

    #[test]
    fn keeps_times_until_they_clearly_change() {
        let dir = std::env::temp_dir().join(format!("evi-times-{}", std::process::id()));
        let path = dir.join("project.json");
        let place = Place::with_files(&["a", "b", "broken"]);

        let mut times = Times::at(path.clone());
        assert!(times.files().is_empty());
        assert_eq!(times.per_byte(&place), 1.0);
        times.update(
            &results(&[
                ("a", 1000.4, None),
                ("b", 50.0, None),
                ("broken", 10.0, Some("syntax error")),
                ("gone", 10.0, None),
            ]),
            &place,
        );

        let mut times = Times::at(path.clone());
        let known =
            |times: &Times| -> Vec<(String, f64)> { times.files().clone().into_iter().collect() };
        assert_eq!(
            known(&times),
            [("a".to_string(), 1000.0), ("b".to_string(), 50.0)]
        );
        times.update(&results(&[("a", 1200.0, None), ("b", 400.0, None)]), &place);
        assert_eq!(
            known(&Times::at(path.clone())),
            [("a".to_string(), 1000.0), ("b".to_string(), 400.0)]
        );

        std::fs::write(&path, "{ broken").unwrap();
        assert!(Times::at(path).files().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remembers_the_blocks_of_files_worth_sharing() {
        let dir = std::env::temp_dir().join(format!("evi-blocks-{}", std::process::id()));
        let path = dir.join("project.json");
        let place = Place::with_files(&["long", "short"]);
        let file = |path: &str, blocks: &[(&str, f64)]| -> TestFile {
            let tests: Vec<_> = blocks
                .iter()
                .map(|(block, time)| {
                    serde_json::json!({
                        "title": "runs", "status": "passed", "block": block, "duration": time
                    })
                })
                .collect();
            let time: f64 = blocks.iter().map(|(_, time)| time).sum();
            serde_json::from_value(
                serde_json::json!({ "path": path, "duration": time + 500.0, "tests": tests }),
            )
            .unwrap()
        };
        let run = |files| Results {
            files,
            ..Results::default()
        };

        let mut times = Times::at(path.clone());
        times.update(
            &run(vec![
                file("long", &[("a", 900.0), ("a", 900.0), ("b", 700.0)]),
                file("short", &[("a", 300.0), ("b", 300.0)]),
            ]),
            &place,
        );
        let mut times = Times::at(path.clone());
        let long = times.split("long");
        assert_eq!(long.setup, 500.0);
        assert_eq!(long.blocks["a"], 1800.0);
        assert_eq!(times.split("short"), SplitFile::default());

        // Without b, there is nothing left to share.
        times.update(&run(vec![file("long", &[("a", 2500.0)])]), &place);
        assert_eq!(Times::at(path).split("long"), SplitFile::default());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
