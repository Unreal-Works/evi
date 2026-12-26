//! Shows results while the tests run. Each file gets its lines as soon as it is done.
//! In a terminal, what is still running follows below, and changes in place.

use std::collections::{BTreeMap, HashSet};
use std::io::{self, Write as _};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use console::Term;
use serde::Deserialize;

use crate::rustudio::Marks;
use crate::testing::output::{self, Tally, one_line, rough_seconds};
use crate::testing::results::{Results, Status, Test, TestFile};
use crate::testing::style::Style;

const SPINNER: [&str; 10] = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
const FRAME: Duration = Duration::from_millis(100);

/// Most tests are over before anyone could read their name.
const SLOW_TEST: Duration = Duration::from_secs(1);

/// What a worker reports during the run, see runner.luau.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Update {
    /// Number of test files for all workers together.
    total: Option<usize>,
    done: Vec<Done>,
    /// The file that is running now, and how many tests it has once it has loaded.
    file: Option<String>,
    count: Option<usize>,
    /// What became of its tests since the last time. Here, `index` tells them apart.
    tests: Vec<Test>,
    /// The titles of the test or hook that is running.
    test: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
struct Done {
    path: String,
    /// How many workers have a part of the file.
    parts: usize,
    /// Missing if none of its tests were for this worker.
    results: Option<TestFile>,
}

/// The path and project of a test file.
type Key = (String, Option<String>);

fn key(file: &TestFile) -> Key {
    (file.path.clone(), file.project.clone())
}

pub struct Live {
    state: Mutex<State>,
    /// Set if there is a terminal to draw in.
    term: Option<Term>,
}

struct State {
    style: Style,
    verbose: bool,
    started: Instant,
    total: Option<usize>,
    workers: Vec<Worker>,
    /// Files that some workers aren't done with, and how many those are.
    shared: BTreeMap<String, (usize, Option<TestFile>)>,
    listed: HashSet<Key>,
    tally: Tally,
    /// The width of each line at the bottom.
    drawn: Vec<usize>,
}

#[derive(Default)]
struct Worker {
    started: bool,
    running: Option<Running>,
    /// Everything it got through.
    done: Vec<TestFile>,
}

struct Running {
    path: String,
    since: Instant,
    count: Option<usize>,
    tests: BTreeMap<Option<usize>, Test>,
    test: Option<(Vec<String>, Instant)>,
}

impl Live {
    pub fn new(workers: usize, verbose: bool, started: Instant) -> Self {
        let term = Term::buffered_stdout();
        Self {
            state: Mutex::new(State::new(Style::stdout(), workers, verbose, started)),
            term: (term.is_term() && !console::is_dumb()).then_some(term),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Take in what a worker reports, and list the files that are done.
    pub fn update(&self, worker: usize, update: &str, marks: &Marks) {
        let update: Update = match serde_json::from_str(update) {
            Ok(update) => update,
            Err(err) => {
                // The results at the end have everything.
                tracing::debug!("can't read an update from the tests: {err}");
                return;
            }
        };
        let mut state = self.state();
        let text = state.apply(worker, update, marks);
        if !text.is_empty() {
            self.print(&mut state, &text, true);
        }
    }

    /// The worker is gone, even if it was in the middle of a file.
    pub fn worker_over(&self, worker: usize) {
        self.state().workers[worker].running = None;
    }

    /// Keep the terminal up to date until the sender of `over` is gone.
    pub fn redraw_until(&self, over: &Receiver<()>) {
        while self.term.is_some() && over.recv_timeout(FRAME) == Err(RecvTimeoutError::Timeout) {
            self.print(&mut self.state(), "", true);
        }
    }

    /// The files that a worker got through, for when its results are missing.
    pub fn files_of(&self, worker: usize) -> Vec<TestFile> {
        std::mem::take(&mut self.state().workers[worker].done)
    }

    /// List the files that no worker reported, and leave nothing else on the screen.
    /// Returns whether any file is listed now.
    pub fn finish(&self, results: &Results) -> bool {
        let mut state = self.state();
        let every_test = state.verbose || results.files.len() == 1;
        let mut text = String::new();
        for file in &results.files {
            if state.listed.insert(key(file)) {
                text += &output::listing(file, &state.style, every_test);
            }
        }
        self.print(&mut state, &text, false);
        !state.listed.is_empty()
    }

    /// Print `text` above what changes in place, and draw that again if `running`.
    fn print(&self, state: &mut State, text: &str, running: bool) {
        // Without a terminal there is nobody to tell about an error either.
        let Some(term) = &self.term else {
            print!("{text}");
            let _ = io::stdout().flush();
            return;
        };
        let (rows, columns) = term
            .size_checked()
            .map_or((24, 80), |(rows, columns)| (rows.into(), columns.into()));
        let lines = if running {
            state.lines(rows, columns, Instant::now())
        } else {
            Vec::new()
        };
        let _ = io::stdout().flush();
        let _ = state.draw(term, columns, text, lines);
    }
}

impl State {
    fn new(style: Style, workers: usize, verbose: bool, started: Instant) -> Self {
        Self {
            style,
            verbose,
            started,
            total: None,
            workers: (0..workers).map(|_| Worker::default()).collect(),
            shared: BTreeMap::new(),
            listed: HashSet::new(),
            tally: Tally::default(),
            drawn: Vec::new(),
        }
    }

    fn every_test(&self) -> bool {
        self.verbose || self.total == Some(1)
    }

    /// Returns the lines of the files that are done now.
    fn apply(&mut self, index: usize, update: Update, marks: &Marks) -> String {
        self.total = update.total.or(self.total);
        let mut text = String::new();
        for mut done in update.done {
            if let Some(file) = &mut done.results {
                file.use_real_time(marks);
                self.workers[index].done.push(file.clone());
            }
            self.workers[index].running = None;
            if let Some(file) = self.join(done) {
                self.tally.add_file(&file);
                self.listed.insert(key(&file));
                text += &output::listing(&file, &self.style, self.every_test());
            }
        }

        let now = Instant::now();
        let worker = &mut self.workers[index];
        worker.started = true;
        let Some(path) = update.file else {
            return text;
        };
        let running = match &mut worker.running {
            Some(running) if running.path == path => running,
            running => running.insert(Running {
                path,
                since: now,
                count: None,
                tests: BTreeMap::new(),
                test: None,
            }),
        };
        running.count = update.count.or(running.count);
        for test in update.tests {
            running.tests.insert(test.index, test);
        }
        running.test = match (update.test, running.test.take()) {
            (Some(titles), Some((known, since))) if titles == known => Some((known, since)),
            (Some(titles), _) => Some((titles, now)),
            (None, _) => None,
        };
        text
    }

    /// The whole file, once every worker is done with it.
    fn join(&mut self, done: Done) -> Option<TestFile> {
        if done.parts <= 1 {
            return done.results;
        }
        let (left, file) = self
            .shared
            .entry(done.path.clone())
            .or_insert((done.parts, None));
        *left = left.saturating_sub(1);
        match (file.as_mut(), done.results) {
            (Some(file), Some(part)) => file.join(part),
            (None, part) => *file = part,
            (Some(_), None) => {}
        }
        if *left > 0 {
            return None;
        }
        self.shared.remove(&done.path)?.1
    }

    /// What is going on, in at most `rows` lines.
    fn lines(&self, rows: usize, columns: usize, now: Instant) -> Vec<String> {
        let style = &self.style;
        let elapsed = now.duration_since(self.started);
        let frame = elapsed.as_millis() / FRAME.as_millis() % SPINNER.len() as u128;
        let spinner = style.yellow(SPINNER[frame as usize]);

        // Workers with a part of the same file count as one.
        let mut files: BTreeMap<&str, Vec<&Running>> = BTreeMap::new();
        for running in self
            .workers
            .iter()
            .filter_map(|worker| worker.running.as_ref())
        {
            files.entry(&running.path).or_default().push(running);
        }
        let mut tally = self.tally.clone();
        let mut lines = Vec::new();
        if !self.workers.iter().any(|worker| worker.started) {
            let what = match self.workers.len() {
                1 => "Starting Rustudio".to_string(),
                count => format!("Starting Rustudio with {count} workers"),
            };
            lines.push(format!(" {spinner} {}", style.dim(what)));
        }

        let mut details = Vec::new();
        for (path, workers) in &files {
            let done = self
                .shared
                .get(*path)
                .and_then(|(_, file)| file.as_ref())
                .map_or(&[][..], |file| &file.tests);
            let tests: Vec<Test> = done
                .iter()
                .chain(workers.iter().flat_map(|running| running.tests.values()))
                .cloned()
                .collect();
            tally.add_tests(&tests);

            let mut facts = Vec::new();
            let counts = workers.iter().filter_map(|running| running.count);
            let count = counts.sum::<usize>();
            if count > 0 {
                let count = count + done.len();
                facts.push(style.dim(format_args!("{}/{count}", tests.len())));
            }
            let failed = tests
                .iter()
                .filter(|test| test.status == Status::Failed)
                .count();
            if failed > 0 {
                facts.push(style.failed(format_args!("{failed} failed")));
            }
            let mut line = facts.join(&style.dim(" | "));
            if let Some(since) = workers.iter().map(|running| running.since).min() {
                if !line.is_empty() {
                    line += &style.dim(" - ");
                }
                line += &style.dim(rough_seconds(now.duration_since(since)));
            }
            let line = format!(
                " {spinner} {} {}{line}{}",
                style.path(path),
                style.dim("("),
                style.dim(")")
            );
            lines.push(line);

            let mut below = Vec::new();
            if self.every_test() {
                let tests = output::listing_so_far(&tests, style);
                below.extend(tests.lines().map(str::to_string));
            }
            for (titles, since) in workers.iter().filter_map(|running| running.test.as_ref()) {
                let time = now.duration_since(*since);
                if time >= SLOW_TEST {
                    let titles = one_line(&titles.join(" > "));
                    // First, since the end of a long title may not fit.
                    let time = style.yellow(format_args!("→ {}", rough_seconds(time)));
                    below.push(format!("   {time} {titles}"));
                }
            }
            details.push((lines.len(), below));
        }

        let mut totals = tally.so_far(self.total, elapsed, style);
        totals.insert(0, String::new());
        // A line that scrolled out of the terminal can't be changed anymore.
        let gap = usize::from(!self.listed.is_empty());
        let room = rows.saturating_sub(1 + gap);
        let mut free = room.saturating_sub(lines.len() + totals.len());
        for (at, mut below) in details.into_iter().rev() {
            // The latest are the last.
            below.drain(..below.len().saturating_sub(free));
            free -= below.len();
            lines.splice(at..at, below);
        }
        lines.truncate(room.saturating_sub(totals.len()));
        lines.extend(totals);
        lines.truncate(room);
        lines.splice(0..0, vec![String::new(); gap]);
        // Nor can one that takes up more than a row.
        for line in &mut lines {
            *line = console::truncate_str(line, columns.saturating_sub(1), "…").into_owned();
        }
        lines
    }

    fn draw(
        &mut self,
        term: &Term,
        columns: usize,
        text: &str,
        lines: Vec<String>,
    ) -> io::Result<()> {
        // A terminal that got narrower wraps the lines it has.
        let rows = |width: &usize| width.div_ceil(columns.max(1)).max(1);
        let drawn: usize = self.drawn.iter().map(rows).sum();
        if drawn > 0 {
            term.move_cursor_up(drawn)?;
            term.clear_to_end_of_screen()?;
        }
        term.write_str(text)?;
        for line in &lines {
            term.write_line(line)?;
        }
        self.drawn = lines
            .iter()
            .map(|line| console::measure_text_width(line))
            .collect();
        term.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAIN: Style = Style {
        color: false,
        columns: Some(80),
    };

    fn state(workers: usize) -> State {
        State::new(PLAIN, workers, false, Instant::now())
    }

    fn apply(state: &mut State, worker: usize, update: &str) -> String {
        let update = serde_json::from_str(update).expect("an update");
        state.apply(worker, update, &Marks::new())
    }

    /// What the terminal shows below the files `seconds` from now.
    fn shown(state: &State, rows: usize, columns: usize, seconds: u64) -> String {
        let now = state.started + Duration::from_secs(seconds) + Duration::from_millis(1);
        state.lines(rows, columns, now).join("\n")
    }

    #[test]
    fn shows_what_is_running_below_what_is_done() {
        let mut state = state(2);
        assert_eq!(
            shown(&state, 24, 80, 1),
            " ⠋ Starting Rustudio with 2 workers

 Test Files  none
      Tests  none
   Duration  1.0s"
        );
        let update = r#"{ "total": 3, "file": "a.spec.luau", "tests": [], "done": [] }"#;
        assert_eq!(apply(&mut state, 0, update), "");
        let update = r#"{ "total": 3, "file": "b.spec.luau", "count": 5, "test": ["B", "waits"],
            "tests": [
                { "index": 1, "ancestors": ["B"], "title": "retried", "status": "failed" },
                { "index": 2, "ancestors": ["B"], "title": "off", "status": "skipped" }
            ] }"#;
        assert_eq!(apply(&mut state, 1, update), "");
        let text = shown(&state, 24, 80, 4);
        assert!(text.contains(" ⠋ a.spec.luau ("), "{text}");
        assert!(text.contains(" ⠋ b.spec.luau (2/5 | 1 failed - "), "{text}");
        assert!(text.contains("s B > waits\n"), "{text}");
        assert!(text.contains("  none (3)\n"), "{text}");
        assert!(text.contains("  1 failed | 1 skipped\n"), "{text}");

        // The second try goes well.
        let update = r#"{ "file": "b.spec.luau", "count": 5, "tests": [
            { "index": 1, "ancestors": ["B"], "title": "retried", "status": "passed" }
        ] }"#;
        apply(&mut state, 1, update);
        let text = shown(&state, 24, 80, 4);
        assert!(text.contains("  1 passed | 1 skipped\n"), "{text}");

        let update = r#"{ "done": [{ "path": "a.spec.luau", "parts": 1, "results":
            { "path": "a.spec.luau", "duration": 12, "tests": [
                { "title": "one", "status": "passed" }
            ] } }] }"#;
        assert_eq!(
            apply(&mut state, 0, update),
            " ✓ a.spec.luau (1 test - 12ms)\n"
        );
        let text = shown(&state, 24, 80, 4);
        assert!(!text.contains("a.spec.luau"), "{text}");
        assert!(text.contains("  1 passed (3)\n"), "{text}");
        assert!(text.contains("  2 passed | 1 skipped\n"), "{text}");
    }

    #[test]
    fn a_shared_file_is_done_when_all_of_its_workers_are() {
        let mut state = state(3);
        let running = |test: &str| {
            format!(
                r#"{{ "file": "a.spec.luau", "count": 2, "tests": [
                    {{ "index": 1, "title": "{test}", "status": "passed" }}
                ] }}"#
            )
        };
        apply(&mut state, 0, &running("one"));
        apply(&mut state, 1, &running("three"));
        let text = shown(&state, 24, 80, 1);
        assert_eq!(text.matches("a.spec.luau (2/4 - ").count(), 1, "{text}");

        let done = |tests: &str| {
            format!(
                r#"{{ "done": [{{ "path": "a.spec.luau", "parts": 3, "results":
                    {{ "path": "a.spec.luau", "tests": [{tests}] }} }}] }}"#
            )
        };
        let second = r#"{ "index": 3, "title": "three", "status": "passed" },
            { "index": 4, "title": "four", "status": "failed" }"#;
        assert_eq!(apply(&mut state, 1, &done(second)), "");
        let text = shown(&state, 24, 80, 1);
        assert!(text.contains("a.spec.luau (3/4 | 1 failed - "), "{text}");
        // The blocks for this worker aren't there anymore.
        let nothing = r#"{ "done": [{ "path": "a.spec.luau", "parts": 3 }] }"#;
        assert_eq!(apply(&mut state, 2, nothing), "");
        let first = r#"{ "index": 1, "title": "one", "status": "passed" },
            { "index": 2, "title": "two", "status": "passed" }"#;
        assert_eq!(
            apply(&mut state, 0, &done(first)),
            " ❯ a.spec.luau (4 tests | 1 failed)\n   ✓ one\n   ✓ two\n   ✓ three\n   × four\n"
        );
        assert_eq!(state.workers[1].done[0].tests.len(), 2);
        assert!(state.workers[2].done.is_empty());
    }

    #[test]
    fn fits_the_terminal() {
        let mut state = state(1);
        let tests: Vec<String> = (1..=30)
            .map(|index| {
                format!(r#"{{ "index": {index}, "title": "test {index}", "status": "passed" }}"#)
            })
            .collect();
        let update = format!(
            r#"{{ "total": 1, "file": "src/日本/a.spec.luau", "count": 40, "tests": [{}] }}"#,
            tests.join(",")
        );
        apply(&mut state, 0, &update);
        for rows in 1..50 {
            for columns in [1, 20, 80] {
                let lines = state.lines(rows, columns, state.started + SLOW_TEST);
                assert!(
                    lines.len() < rows.max(1) || lines.is_empty(),
                    "{rows}: {lines:?}"
                );
                for line in &lines {
                    assert!(console::measure_text_width(line) < columns.max(2), "{line}");
                }
            }
        }
        // The latest tests stay.
        let text = shown(&state, 12, 80, 1);
        assert!(
            text.contains("test 30\n") && !text.contains("test 20\n"),
            "{text}"
        );
        assert!(shown(&state, 60, 80, 1).contains("test 1\n"));
    }
}
