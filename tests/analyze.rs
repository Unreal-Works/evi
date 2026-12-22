//! Which sourcemap `evi analyze` and `evi check` read, and that they leave the
//! project's own alone.

mod common;

use std::fs;

use common::*;

const SOURCEMAP: &str = "sourcemap.json";

/// Fails unless analysis knows about both a module and a part.
const USES_BOTH: &str = "--!strict\n\
     local ReplicatedStorage = game:GetService(\"ReplicatedStorage\")\n\n\
     local count: number = require(ReplicatedStorage.Shared.Count)\n\
     local floor: Part = workspace.Floor\n\n\
     return { count = count, floor = floor }\n";

fn project() -> Project {
    let project = Project::new();
    project.write("src/shared/Count.luau", "--!strict\nreturn 1\n");
    project.write(
        "src/workspace/Floor.model.json",
        "{ \"ClassName\": \"Part\" }\n",
    );
    project.write("src/shared/Uses.luau", USES_BOTH);
    project
}

/// Runs evi with a temporary folder of its own, and checks that no sourcemap
/// stays behind in it.
fn run(project: &Project, args: &[&str]) -> (bool, String) {
    let temp = project.root.join("temp");
    fs::create_dir_all(&temp).expect("temp dir");
    let output = project
        .command(args)
        .env("TMPDIR", &temp)
        .env("TMP", &temp)
        .env("TEMP", &temp)
        .output()
        .expect("evi runs");
    let left: Vec<_> = fs::read_dir(&temp)
        .expect("temp dir")
        .map(|entry| entry.expect("entry").file_name())
        .filter(|name| name.to_string_lossy().starts_with("evi-run-"))
        .collect();
    assert!(left.is_empty(), "{left:?} left behind by {args:?}");
    (output.status.success(), text(&output))
}

#[track_caller]
fn passes(project: &Project, args: &[&str]) -> String {
    let (success, shown) = run(project, args);
    assert!(success, "evi {args:?}: {shown}");
    shown
}

#[track_caller]
fn fails(project: &Project, args: &[&str], expected: &str) {
    let (success, shown) = run(project, args);
    assert!(
        !success && shown.contains(expected),
        "evi {args:?}: {shown}"
    );
}

#[test]
fn needs_no_sourcemap_and_writes_none() {
    let project = project();
    for command in ["analyze", "check"] {
        let shown = passes(&project, &[command]);
        assert!(!shown.contains("Created sourcemap"), "{shown}");
        assert!(!project.path(SOURCEMAP).exists(), "{command} wrote one");
    }
}

#[test]
fn ignores_an_outdated_sourcemap() {
    let project = project();
    let outdated = "{\"name\":\"game\",\"className\":\"DataModel\",\"children\":[]}";
    project.write(SOURCEMAP, outdated);
    passes(&project, &["analyze"]);
    passes(&project, &["check"]);
    assert_eq!(project.read(SOURCEMAP), outdated);

    // Asking for it is another matter, in either way.
    let expected = "Key 'Floor' not found";
    fails(&project, &["analyze", "--sourcemap", SOURCEMAP], expected);
    fails(
        &project,
        &["analyze", "--", "--sourcemap", SOURCEMAP, "src"],
        expected,
    );
}

#[test]
fn an_explicit_sourcemap_has_to_exist_and_be_the_only_one() {
    let project = project();
    fails(
        &project,
        &["analyze", "--sourcemap", "nope.json"],
        "the sourcemap nope.json does not exist",
    );
    project.succeed(&["sourcemap", "--", "--include-non-scripts"]);
    passes(&project, &["analyze", "--sourcemap", SOURCEMAP]);
    fails(
        &project,
        &[
            "analyze",
            "--sourcemap",
            SOURCEMAP,
            "--",
            "--sourcemap=sourcemap.json",
            "src",
        ],
        "takes only one",
    );
}

#[test]
fn finds_files_of_a_project_file_in_another_folder() {
    let project = project();
    let nested = project
        .read("default.project.json")
        .replace("\"src/", "\"../src/");
    project.write("rojo/game.project.json", nested);
    fs::remove_file(project.path("default.project.json")).expect("remove project file");
    let config = project
        .read("evi.toml")
        .replace("default.project.json", "rojo/game.project.json");
    project.write("evi.toml", config);
    passes(&project, &["analyze"]);
}

#[test]
fn uses_the_existing_sourcemap_without_a_rojo_project() {
    let project = project();
    project.succeed(&["sourcemap", "--", "--include-non-scripts"]);
    fs::remove_file(project.path("default.project.json")).expect("remove project file");
    passes(&project, &["analyze"]);
    fs::remove_file(project.path(SOURCEMAP)).expect("remove sourcemap");
    fails(&project, &["analyze"], "Key 'Floor' not found");
}

#[test]
fn a_broken_project_file_is_an_error() {
    let project = project();
    project.succeed(&["sourcemap", "--", "--include-non-scripts"]);
    project.write("default.project.json", "{ \"name\": ");
    for command in ["analyze", "check"] {
        fails(
            &project,
            &[command],
            "failed to make a sourcemap for the analysis",
        );
    }
}

/// `evi check` used to have a step for the sourcemap.
#[test]
fn accepts_the_old_check_setting() {
    let project = project();
    let config = project.read("evi.toml");
    assert!(!config.contains("sourcemap = "), "{config}");
    project.write(
        "evi.toml",
        config.replace("[checks]\n", "[checks]\nsourcemap = false\n"),
    );
    passes(&project, &["check"]);
}
