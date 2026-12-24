//! Remembers how long each test file takes, so that parallel workers can get
//! equal shares of the time.

use std::collections::BTreeMap;
use std::path::PathBuf;

use crate::cache;
use crate::testing::place::{self, Place};
use crate::testing::results::Results;

/// Milliseconds that each test file of a project took, by path.
///
/// They stay on this machine, outside the project. Without them, such as on a
/// fresh CI runner, the size of a file has to do.
pub struct Times {
    path: PathBuf,
    files: BTreeMap<String, f64>,
}

impl Times {
    /// What is known about the project in the current directory. Counting
    /// coverage slows down some files more than others, so those runs have
    /// times of their own.
    pub fn load(coverage: bool) -> Self {
        Self::at(cache::project_file(if coverage {
            "test-coverage"
        } else {
            "test"
        }))
    }

    fn at(path: PathBuf) -> Self {
        let mut files: BTreeMap<String, f64> = cache::read(&path);
        files.retain(|_, time| time.is_finite() && *time >= 0.0);
        Self { path, files }
    }

    pub fn files(&self) -> &BTreeMap<String, f64> {
        &self.files
    }

    /// Milliseconds to expect for each byte of a test file that has no time yet.
    pub fn per_byte(&self, place: &Place) -> f64 {
        let (time, bytes) = self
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
            if self
                .files
                .get(&file.path)
                .is_some_and(|old| near(*old, time))
            {
                continue;
            }
            self.files.insert(file.path.clone(), time.round());
            changed = true;
        }
        let known = self.files.len();
        self.files.retain(|path, _| place.file(path).is_some());
        if !changed && self.files.len() == known {
            return;
        }
        // The next run works without them.
        if let Err(err) = cache::write(&self.path, &self.files) {
            tracing::debug!("couldn't remember the test times: {err:#}");
        }
    }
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
}
