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

/// Has Rojo write the project's own sourcemap.
fn write_sourcemap(project: &Project) {
    project.succeed(&[
        "tool",
        "rojo",
        "sourcemap",
        "default.project.json",
        "--include-non-scripts",
        "-o",
        SOURCEMAP,
    ]);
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
fn a_folder_can_have_any_name() {
    let project = Project::empty();
    project.write("мой проект/evi.toml", "");
    project.write(
        "мой проект/src/Main.luau",
        "--!strict\nlocal wrong: string = 1\nreturn wrong\n",
    );
    let output = project
        .command(&["analyze"])
        .current_dir(project.path("мой проект"))
        .output()
        .expect("evi runs");
    let shown = text(&output);
    assert!(
        !output.status.success() && shown.contains("TypeError"),
        "{shown}"
    );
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
    write_sourcemap(&project);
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
    let config = project.read("evi.toml");
    let settings = "[project]\nrojo_project = \"rojo/game.project.json\"\n";
    project.write("evi.toml", format!("{config}\n{settings}"));
    passes(&project, &["analyze"]);
}

#[test]
fn uses_the_existing_sourcemap_without_a_rojo_project() {
    let project = project();
    write_sourcemap(&project);
    fs::remove_file(project.path("default.project.json")).expect("remove project file");
    passes(&project, &["analyze"]);
    fs::remove_file(project.path(SOURCEMAP)).expect("remove sourcemap");
    fails(&project, &["analyze"], "Key 'Floor' not found");
}

#[test]
fn a_broken_project_file_is_an_error() {
    let project = project();
    write_sourcemap(&project);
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
        format!("{config}\n[checks]\nsourcemap = false\n"),
    );
    passes(&project, &["check"]);
}

/// Uses what the types of the bundled Jest offer.
const USES_JEST: &str = r#"--!strict
local JestGlobals = require("@JestGlobals")

local describe = JestGlobals.describe
local expect = JestGlobals.expect
local it = JestGlobals.it
local jest = JestGlobals.jest

JestGlobals.beforeEach(function()
	jest.useFakeTimers()
end)

describe("counting", function()
	it("adds", function()
		expect(1 + 1).toBe(2)
		expect(0.1 + 0.2).never.toBeCloseTo(0.4, 5)
		expect({ 1 }).toEqual(expect.arrayContaining({ expect.any("number") }))
	end, 1000)

	it.each({ { 1, 2 }, { 2, 3 } })("adds one to %d", function(before: number, after: number)
		expect(before + 1).toBe(after)
	end)
	it.skip("skips", function() end)
	it.todo("subtracts")
	JestGlobals.xit("skips as well", function() end)

	it("mocks", function()
		local mock, call = jest.fn(function(count: number)
			return count
		end)
		call(1)
		expect(mock).toHaveBeenCalledWith(1)
	end)
end)

describe.skip("skipped", function() end)
describe.each({ 1, 2 })("each %d", function() end)
expect.extend({})
"#;

#[test]
fn both_type_solvers_understand_the_bundled_jest() {
    let project = project();
    let config = project.read("evi.toml");
    let line = "it(\"adds\"";
    let mistakes = [
        USES_JEST.replacen(line, "it(5", 1),
        USES_JEST.replacen("1000)", "\"soon\")", 1),
        USES_JEST.replacen(".toBe(2)", ".toBeTwo(2)", 1),
        USES_JEST.replacen("it.skip(", "it.jump(", 1),
        USES_JEST.replacen("describe(\"counting\"", "describe(nil", 1),
    ];
    for solver in ["old", "new"] {
        project.write(
            "evi.toml",
            format!("{config}\n[analyze]\nsolver = \"{solver}\"\n"),
        );
        project.write("src/shared/Count.spec.luau", USES_JEST);
        passes(&project, &["analyze"]);
        for mistake in &mistakes {
            project.write("src/shared/Count.spec.luau", mistake);
            fails(&project, &["analyze"], "Count.spec.luau");
        }
    }
}

#[test]
fn the_projects_own_jest_globals_win() {
    let project = project();
    let config = project.read("evi.toml");
    project.write(
        "src/shared/Count.spec.luau",
        "--!strict\nlocal own: \"alias\" | \"package\" = require(\"@JestGlobals\")\nreturn own\n",
    );
    fails(&project, &["analyze"], "Count.spec.luau");

    project.write(
        "DevPackages/JestGlobals.lua",
        "return \"package\" :: \"package\"\n",
    );
    passes(&project, &["analyze"]);
    fs::remove_dir_all(project.path("DevPackages")).expect("remove package");

    project.write("lib/Own.luau", "return \"alias\" :: \"alias\"\n");
    project.write(
        "evi.toml",
        format!("{config}\n[aliases]\njestglobals = \"lib/Own\"\n"),
    );
    passes(&project, &["analyze"]);
}

#[test]
fn checks_on_all_cores_with_the_same_result_each_time() {
    let project = Project::new();
    // Each module requires the next one, and the last one the first again.
    let count = 40;
    for index in 0..count {
        project.write(
            &format!("src/shared/Module{index}.luau"),
            &format!(
                "--!strict\n\
                 local other = require(\"./Module{}\")\n\n\
                 export type Item = {{ value: number, next: other.Item? }}\n\n\
                 local missing = script.Parent:WaitForChild(\"Missing\", 5)\n\
                 local wrong: number = script.Parent:WaitForChild(\"Module{index}\").Name\n\n\
                 return {{ missing = missing.Name, wrong = wrong, item = {{ value = \"\" }} :: Item }}\n",
                (index + 1) % count
            ),
        );
    }
    let analyze = || {
        let (success, shown) = run(&project, &["-v", "analyze"]);
        assert!(!success, "{shown}");
        let checked = shown
            .lines()
            .find(|line| line.contains("checked on all cores"))
            .unwrap_or_else(|| panic!("nothing checked in parallel: {shown}"));
        assert!(!checked.contains("modules=0"), "{checked}");
        // Windows shows the errors without code frames.
        shown
            .lines()
            .filter(|line| line.contains(".luau") && !line.contains("DEBUG"))
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    let first = analyze();
    for index in 0..count {
        let name = format!("Module{index}.luau");
        assert!(
            first.iter().any(|line| line.contains(&name)),
            "{name} is missing in {first:?}"
        );
    }
    assert_eq!(analyze(), first);
}
