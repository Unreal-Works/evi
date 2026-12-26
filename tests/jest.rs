//! Runs `evi test` for real. Needs a Rustudio that evi can discover: without
//! one these tests do nothing, unless EVI_REQUIRE_RUSTUDIO is set.

use std::fs;
use std::io::{BufRead as _, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::Value;

struct Project(PathBuf);

impl Project {
    fn new(name: &str, files: &[(&str, &str)]) -> Self {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "evi-jest-{}-{}-{name}",
            std::process::id(),
            COUNT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        let project = Self(dir);
        project.write(
            "default.project.json",
            r#"{ "name": "test", "tree": { "$className": "DataModel",
                "ReplicatedStorage": { "Shared": { "$path": "src/shared" } },
                "ServerScriptService": { "Server": { "$path": "src/server" } } } }"#,
        );
        project.write("src/server/.gitkeep", "");
        for (path, contents) in files {
            project.write(path, contents);
        }
        project
    }

    /// The example project, so that it keeps working.
    fn example() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/testing/src/shared");
        let read = |name: &str| fs::read_to_string(root.join(name)).expect("read example");
        Self::new(
            "example",
            &[
                ("src/shared/Inventory.luau", &read("Inventory.luau")),
                (
                    "src/shared/Inventory.spec.luau",
                    &read("Inventory.spec.luau"),
                ),
            ],
        )
    }

    /// The modules in tests/fixtures/sandbox.
    fn sandbox() -> Self {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/sandbox");
        let project = Self::new("sandbox", &[]);
        for entry in fs::read_dir(root).expect("read fixture") {
            let path = entry.expect("entry").path();
            let name = path.file_name().unwrap().to_string_lossy();
            let contents = fs::read_to_string(&path).expect("read module");
            project.write(&format!("src/shared/{name}"), &contents);
        }
        project
    }

    fn write(&self, path: &str, contents: &str) {
        let path = self.0.join(path);
        fs::create_dir_all(path.parent().expect("parent")).expect("create directory");
        fs::write(path, contents).expect("write file");
    }

    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.0.join(path)).unwrap_or_else(|err| panic!("{path}: {err}"))
    }

    /// Where evi keeps what it remembers, apart from the real one.
    fn cache(&self) -> PathBuf {
        self.0.join(".cache")
    }

    /// The file with how long the tests took. The `kind` is `test` or `test/coverage`.
    fn times(&self, kind: &str) -> PathBuf {
        fs::read_dir(self.cache().join("evi").join(kind))
            .expect("evi remembers the times")
            .map(|entry| entry.expect("entry").path())
            .find(|path| path.is_file())
            .expect("a file for the project")
    }

    /// Have evi expect 5 seconds for each block of a test file.
    fn remember_blocks(&self, kind: &str, file: &str, blocks: &[&str]) {
        let blocks: serde_json::Map<String, Value> = blocks
            .iter()
            .map(|block| (block.to_string(), 5000.into()))
            .collect();
        let mut times = serde_json::json!({ "files": {}, "split": {} });
        times["files"][file] = (blocks.len() * 5000).into();
        times["split"][file] = serde_json::json!({ "setup": 100, "blocks": blocks });
        fs::write(self.times(kind), times.to_string()).expect("write times");
    }

    fn evi(&self, args: &[&str]) -> Run {
        self.evi_with(args, ("NO_COLOR", "1"))
    }

    fn evi_with(&self, args: &[&str], variable: (&str, &str)) -> Run {
        let output = self.command(args, variable).output().expect("run evi");
        Run::from(output)
    }

    fn command(&self, args: &[&str], (name, value): (&str, &str)) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_evi"));
        command
            .env("EVI_SKIP_LAUNCHER", "1")
            .args(args)
            .current_dir(&self.0)
            .env_remove("NO_COLOR")
            .env_remove("CLICOLOR_FORCE")
            .env(name, value)
            .env_remove("CI")
            .env("XDG_CACHE_HOME", self.cache());
        command
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Run {
    code: Option<i32>,
    text: String,
}

impl From<Output> for Run {
    fn from(output: Output) -> Self {
        Self {
            code: output.status.code(),
            text: format!(
                "{}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            ),
        }
    }
}

impl Run {
    #[track_caller]
    fn expect(&self, code: i32, parts: &[&str]) -> &Self {
        assert_eq!(self.code, Some(code), "{}", self.text);
        for part in parts {
            assert!(
                self.text.contains(part),
                "missing {part:?} in\n{}",
                self.text
            );
        }
        self
    }
}

fn has_rustudio() -> bool {
    let found = std::env::var_os("EVI_RUSTUDIO").is_some_and(|bin| Path::new(&bin).is_file())
        || std::env::var_os("PATH").is_some_and(|path| {
            std::env::split_paths(&path).any(|dir| {
                dir.join(format!("rustudio{}", std::env::consts::EXE_SUFFIX))
                    .is_file()
            })
        });
    assert!(
        found || std::env::var_os("EVI_REQUIRE_RUSTUDIO").is_none(),
        "EVI_REQUIRE_RUSTUDIO is set, but there is no rustudio on PATH or in EVI_RUSTUDIO"
    );
    if !found {
        eprintln!("skipped: no Rustudio found");
    }
    found
}

/// A spec file with the usual requires in front of `body`.
fn spec(body: &str) -> String {
    format!(
        "local ReplicatedStorage = game:GetService(\"ReplicatedStorage\")\n\
         local JestGlobals = require(\"@JestGlobals\")\n\
         local describe, it, expect = JestGlobals.describe, JestGlobals.it, JestGlobals.expect\n\
         {body}\n"
    )
}

#[test]
fn coverage_of_the_example_matches_a_count_by_hand() {
    if !has_rustudio() {
        return;
    }
    let project = Project::example();
    let run = project.evi(&[
        "test",
        "--coverage",
        "--coverage-reporters",
        "text,json,lcov",
    ]);
    // 18 statements, of which lines 25 and 36 never run; 4 functions, of which
    // isFull is never called; and 6 branch arms, of which `amount <= 0` is
    // never taken.
    run.expect(
        0,
        &[
            "Tests  2 passed (2)",
            "  Inventory.luau |   88.88 |    83.33 |      75 |   88.88 | 25,36",
        ],
    );

    let json: Value = serde_json::from_str(&project.read("coverage/coverage-final.json")).unwrap();
    let file = json.as_object().unwrap().values().next().unwrap();
    let hits_on_line = |line: u64| {
        file["statementMap"]
            .as_object()
            .unwrap()
            .iter()
            .find(|(_, span)| span["start"]["line"] == line)
            .map(|(id, _)| file["s"][id].as_u64().unwrap())
    };
    // add() runs four times, and each run counts the inventory once.
    assert_eq!(hits_on_line(24), Some(4));
    assert_eq!(hits_on_line(16), Some(4));
    // It held an item during two of those counts, and three adds fit.
    assert_eq!(hits_on_line(17), Some(2));
    assert_eq!(hits_on_line(30), Some(3));
    assert_eq!(hits_on_line(25), Some(0));

    let lcov = project.read("coverage/lcov.info");
    assert!(lcov.contains("SF:src/shared/Inventory.luau\n"), "{lcov}");
    assert!(lcov.contains("LF:18\nLH:16\n"), "{lcov}");

    // Neither the project nor a normal build got Jest from any of this.
    assert!(!project.0.join("build").exists());
    project.evi(&["build", "-o", "out.rbxlx"]).expect(0, &[]);
    assert!(!project.read("out.rbxlx").contains("JestRuntime"));
}

#[test]
fn failures_exit_with_1_and_point_at_the_code() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "failures",
        &[
            (
                "src/shared/Math.luau",
                "local Math = {}\n\nfunction Math.half(x)\n    return x / nil\nend\n\nreturn Math\n",
            ),
            (
                "src/shared/Math.spec.luau",
                &spec(
                    "describe(\"math\", function()\n    it(\"adds\", function()\n        \
                     expect(1 + 1).toBe(3)\n    end)\n    it(\"halves\", function()\n        \
                     require(ReplicatedStorage.Shared.Math).half(2)\n    end)\n    \
                     it(\"works\", function() expect(true).toBe(true) end)\nend)",
                ),
            ),
            ("src/shared/Broken.spec.luau", "local = 1\n"),
        ],
    );
    project.evi(&["test"]).expect(
        1,
        &[
            "✗ src/shared/Broken.spec.luau (could not run)",
            "❯ src/shared/Math.spec.luau (3 tests | 2 failed",
            "FAIL  src/shared/Math.spec.luau > math > adds",
            "❯ src/shared/Math.spec.luau:6\n",
            "> 6 |         expect(1 + 1).toBe(3)",
            "Expected: 3",
            "Received: 2",
            "math > halves",
            "src/shared/Math.luau:4",
            "src/shared/Broken.spec.luau:1",
            "Test Files  2 failed (2)",
            "Tests  2 failed | 1 passed (3)",
        ],
    );

    // Instrumenting the module must not move its lines.
    project
        .evi(&["test", "Math", "--coverage", "-t", "halves"])
        .expect(
            1,
            &["src/shared/Math.luau:4", "Tests  1 failed | 2 skipped (3)"],
        );
    project
        .evi(&["test", "src/shared/Math.spec.luau", "-t", "works"])
        .expect(0, &["Test Files  1 passed (1)"]);
    project
        .evi(&["test", "Math", "Broken"])
        .expect(1, &["Test Files  2 failed (2)"]);
    project
        .evi(&["test", "Math", "-t", "works|halves"])
        .expect(1, &["Tests  1 failed | 1 passed | 1 skipped (3)"]);
    project
        .evi(&["test", "Nothing"])
        .expect(1, &["no test file matches Nothing"]);
    project
        .evi(&["test", "Nothing", "--pass-with-no-tests"])
        .expect(0, &["No tests found"]);
}

#[test]
fn color_is_for_terminals_and_those_who_ask() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "color",
        &[
            ("src/shared/Bag.luau", "return {}\n"),
            (
                "src/shared/Bag.spec.luau",
                &spec(
                    "it(\"holds\", function()\n    warn(\"careful\")\n    \
                     expect({ wood = 1 }).toEqual({ wood = 2 })\nend)",
                ),
            ),
            (
                "src/shared/Shop.spec.luau",
                &spec("require(ReplicatedStorage.Shared.Missing)"),
            ),
        ],
    );
    let parts = [
        "Missing is not a valid member",
        "-   \"wood\": 2,",
        "+   \"wood\": 1,",
        "WARN",
    ];
    // Nothing here is a terminal.
    let plain = project.evi_with(&["test", "--coverage"], ("CLICOLOR_FORCE", "0"));
    plain.expect(1, &parts);
    assert!(!plain.text.contains('\x1b'), "{}", plain.text);

    // Jest itself colors the diff.
    project.evi_with(&["test"], ("CLICOLOR_FORCE", "1")).expect(
        1,
        &[
            "\x1b[1;37;41m FAIL \x1b[0m",
            "\x1b[32m-   \"wood\": 2,\x1b[39m",
            "\x1b[31m+   \"wood\": 1,\x1b[39m",
        ],
    );
}

#[test]
fn a_jest_in_the_project_or_a_model_replaces_the_bundled_one() {
    if !has_rustudio() {
        return;
    }
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR")).join("vendor/jest-roblox/jest-roblox.rbxm");
    let project = Project::new(
        "override",
        &[(
            "src/shared/Where.spec.luau",
            "local ReplicatedStorage = game:GetService(\"ReplicatedStorage\")\n\
             local JestGlobals = require(\"@JestGlobals\")\n\
             JestGlobals.it(\"runs\", function()\n    \
             print(\"own copy:\", ReplicatedStorage:FindFirstChild(\"DevPackages\") ~= nil)\n    \
             print(\"injected copy:\", ReplicatedStorage:FindFirstChild(\"Jest\") ~= nil)\nend)\n",
        )],
    );
    project
        .evi(&["test"])
        .expect(0, &["own copy: false", "injected copy: true"]);

    // A model file goes where the bundled one would.
    fs::copy(&bundled, project.0.join("my-jest.rbxm")).unwrap();
    project
        .evi(&["test", "--jest", "my-jest.rbxm"])
        .expect(0, &["own copy: false", "injected copy: true"]);
    project
        .evi(&["test", "--jest", "missing.rbxm"])
        .expect(1, &["missing.rbxm"]);

    // A Jest that the project builds is used without asking.
    fs::create_dir_all(project.0.join("DevPackages")).unwrap();
    fs::copy(&bundled, project.0.join("DevPackages/Jest.rbxm")).unwrap();
    project.write(
        "default.project.json",
        r#"{ "name": "test", "tree": { "$className": "DataModel", "ReplicatedStorage": {
            "Shared": { "$path": "src/shared" }, "DevPackages": { "$path": "DevPackages" } } } }"#,
    );
    project
        .evi(&["test"])
        .expect(0, &["own copy: true", "injected copy: false"]);
    project
        .evi(&[
            "test",
            "--jest",
            "game.ReplicatedStorage.DevPackages.Jest._Index.Jest",
        ])
        .expect(0, &["own copy: true", "injected copy: false"]);
}

#[test]
fn snapshots_and_jest_config_work_on_disk() {
    if !has_rustudio() {
        return;
    }
    let snapshot = "src/shared/checks/__snapshots__/Shape.check.snap.luau";
    let project = Project::new(
        "snapshots",
        &[
            (
                "src/shared/jest.config.luau",
                "return { testMatch = { \"**/*.check\" }, displayName = \"checks\" }\n",
            ),
            (
                "src/shared/checks/Shape.check.luau",
                &spec(
                    "it(\"keeps its shape\", function()\n    expect({ sides = 4 }).toMatchSnapshot()\nend)",
                ),
            ),
            (
                "src/shared/ignored.spec.luau",
                "error(\"testMatch leaves this out\")\n",
            ),
        ],
    );
    project
        .evi(&["test", "--ci"])
        .expect(1, &["Test Files  1 failed (1)"]);
    project.evi(&["test"]).expect(
        0,
        &[
            "[checks] ✓ src/shared/checks/Shape.check.luau",
            "Snapshots  1 written (1)",
        ],
    );
    assert!(project.read(snapshot).contains("sides"));
    project
        .evi(&["test"])
        .expect(0, &["Snapshots  1 passed (1)"]);

    let changed = project
        .read("src/shared/checks/Shape.check.luau")
        .replace("sides = 4", "sides = 5");
    project.write("src/shared/checks/Shape.check.luau", &changed);
    project
        .evi(&["test"])
        .expect(1, &["Snapshots  1 failed (1)"]);
    project
        .evi(&["test", "-u"])
        .expect(0, &["Snapshots  1 updated (1)"]);
    assert!(project.read(snapshot).contains("5"));
}

#[test]
fn game_scripts_only_run_when_asked() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "scripts",
        &[
            (
                "src/server/main.server.luau",
                "workspace:SetAttribute(\"GameRan\", true)\n",
            ),
            (
                "src/shared/Game.spec.luau",
                &spec(
                    "it(\"looks\", function()\n    task.wait(0.2)\n    \
                     print(\"game ran:\", workspace:GetAttribute(\"GameRan\") == true)\nend)",
                ),
            ),
        ],
    );
    project.evi(&["test"]).expect(0, &["game ran: false"]);
    project
        .evi(&["test", "--run-scripts"])
        .expect(0, &["game ran: true"]);
}

#[test]
fn a_player_is_there_when_asked() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "player",
        &[(
            "src/shared/Player.spec.luau",
            &spec(
                "it(\"looks\", function()\n    \
                 print(\"players:\", #game:GetService(\"Players\"):GetPlayers())\nend)",
            ),
        )],
    );
    let run = |args: &[&str]| project.evi(&[&["test"], args].concat());
    run(&[]).expect(0, &["players: 0"]);
    run(&["--player"]).expect(0, &["players: 1"]);
    run(&["--run-scripts"]).expect(0, &["players: 1"]);
    run(&["--run-scripts", "--no-player"]).expect(0, &["players: 0"]);
    project.write("evi.toml", "[test]\nplayer = true\n");
    run(&[]).expect(0, &["players: 1"]);
    run(&["--no-player"]).expect(0, &["players: 0"]);
}

#[test]
fn results_arrive_when_the_client_answers_last() {
    if !has_rustudio() {
        return;
    }
    let ask = |answer: &str| {
        spec(&format!(
            "it(\"asks\", function()\n    \
             local player = game:GetService(\"Players\"):GetPlayers()[1]\n    \
             local remote = Instance.new(\"RemoteFunction\", ReplicatedStorage)\n    \
             remote.Name = \"Ask\"\n    \
             local client = Instance.new(\"LocalScript\")\n    \
             client.Source = [[game.ReplicatedStorage:WaitForChild(\"Ask\").OnClientInvoke = \
             function() return \"yes\" end]]\n    \
             client.Parent = player:WaitForChild(\"PlayerGui\")\n    \
             expect(remote:InvokeClient(player)).toBe(\"{answer}\")\nend)"
        ))
    };
    let project = Project::new("client", &[("src/shared/Ask.spec.luau", &ask("yes"))]);
    project
        .evi(&["test", "--player"])
        .expect(0, &["Tests  1 passed (1)"]);
    project.write("src/shared/Ask.spec.luau", &ask("no"));
    project
        .evi(&["test", "--player"])
        .expect(1, &["Tests  1 failed (1)", "Received: \"yes\""]);
}

#[test]
fn jest_sandbox_works_with_and_without_an_environment() {
    if !has_rustudio() {
        return;
    }
    let project = Project::sandbox();
    // As many locals as Luau allows.
    let mut many: String = (0..200).map(|i| format!("local a{i} = {i}\n")).collect();
    many.push_str("return { last = a199, script = script, floor = math.floor(1.5) }\n");
    project.write("src/shared/Many.luau", &many);
    // Another file, for which Jest has loaded the modules before.
    project.write(
        "src/shared/Again.spec.luau",
        &spec(
            "it(\"starts over\", function()\n    \
             expect(require(\"./Counter\").add()).toBe(1)\n    \
             expect(require(\"./Globals\").loads()).toBe(1)\n    \
             expect(require(\"./Environment\").caller()).toBe(script)\nend)",
        ),
    );
    let run = project.evi(&["test", "--verbose"]);
    run.expect(0, &["Tests  11 passed (11)"]);
    project
        .evi(&["test", "--coverage", "-t", "mocks|apart|over"])
        .expect(
            0,
            &[
                "Tests  4 passed | 7 skipped (11)",
                "Dice.luau",
                "Globals.luau",
            ],
        );
}

#[test]
fn the_bundled_jest_has_fixes() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "fixes",
        &[(
            "src/shared/fixes.spec.luau",
            &spec(
                r#"local jest = JestGlobals.jest

it("compares values with a locked metatable", function()
	expect("text").toStrictEqual("text")
	expect(workspace).toStrictEqual(workspace)
	expect({ at = Vector3.new(1, 2, 3) }).toStrictEqual({ at = Vector3.new(1, 2, 3) })
	expect({ at = Vector3.new(1, 2, 3) }).never.toStrictEqual({ at = Vector3.new(1, 2, 4) })
	expect({}).never.toStrictEqual(setmetatable({}, { __index = {} }))
end)

it("measures tables with holes and keys", function()
	expect({ 1, nil, 3 } :: any).toHaveLength(3)
	expect({ 1, 2, name = "a" } :: any).toHaveLength(2)
end)

it("mocks promises", function()
	local load = jest.fn()
	load.mockResolvedValue(5).mockRejectedValueOnce("offline")
	expect(load()).rejects.toBe("offline"):expect()
	expect(load()).resolves.toBe(5):expect()
end)

it.each({ { -1, "negative" } })("knows that %i is %s", function() end)

it("has its own matchers", function()
	expect.extend({
		toBeEven = function(_, received)
			return { pass = received % 2 == 0, message = function() return "odd" end }
		end,
	})
	expect(2).toBeEven()
	expect(3).never.toBeEven()
	expect(function() expect(1).toBeOdd() end).toThrow()
end)"#,
            ),
        )],
    );
    project
        .evi(&["test", "--verbose"])
        .expect(0, &["Tests  5 passed (5)", "knows that -1 is negative"]);
    project
        .evi(&["test", "-t", "MOCKS"])
        .expect(0, &["Tests  1 passed | 4 skipped (5)"]);
}

#[test]
fn finished_test_files_free_their_memory() {
    if !has_rustudio() {
        return;
    }
    let file = spec(
        r#"local value = {}
local previous = _G.value
_G.value = setmetatable({ value }, { __mode = "v" })

it("lets go of the file before", function()
	expect(value).toEqual({})
	for _ = 1, 200 do
		if not previous or not previous[1] then
			break
		end
		-- Makes the garbage collector work.
		table.create(100000, 0)
		task.wait()
	end
	expect(previous and previous[1]).toBeNil()
end)"#,
    );
    let project = Project::new(
        "memory",
        &[
            ("src/shared/a.spec.luau", &file),
            ("src/shared/b.spec.luau", &file),
        ],
    );
    project
        .evi(&["test", "-j", "1"])
        .expect(0, &["Tests  2 passed (2)"]);
}

#[test]
fn runs_that_cannot_finish_say_why() {
    let project = Project::new(
        "stuck",
        &[(
            "src/shared/Stuck.spec.luau",
            &spec("it(\"waits\", function()\n    task.wait(60)\nend, 60000)"),
        )],
    );
    project.write("evi.toml", "[rustudio]\nbin = \"/nowhere/rustudio\"\n");
    project.evi(&["test"]).expect(
        1,
        &["evi test runs Jest in Rustudio", "rustudio.bin in evi.toml"],
    );
    if !has_rustudio() {
        return;
    }
    project.write("evi.toml", "");
    project.evi(&["test", "--timeout", "3"]).expect(
        1,
        &[
            "did not finish within 3 seconds",
            "src/shared/Stuck.spec.luau > waits was still running",
        ],
    );
    project.write("src/shared/Stuck.spec.luau", "task.wait(60)\n");
    project
        .evi(&["test", "--timeout", "3"])
        .expect(1, &["src/shared/Stuck.spec.luau was still loading"]);
    // The script limit is longer than the run may take.
    project.write("src/shared/Stuck.spec.luau", "while true do end\n");
    project
        .evi(&["test", "--timeout", "3"])
        .expect(1, &["without a yield"]);
}

#[test]
fn coverage_thresholds_and_unloaded_files_fail_the_run() {
    if !has_rustudio() {
        return;
    }
    let project = Project::example();
    project.write("src/shared/Unused.luau", "local x = 1\nreturn x\n");
    project.write(
        "evi.toml",
        "[test.coverage]\nenabled = true\nreporters = [\"text\"]\ninclude = [\"src/shared/*\"]\n\n\
         [test.coverage.threshold]\nstatements = 90\n",
    );
    project.evi(&["test"]).expect(
        1,
        &[
            "Tests  2 passed (2)",
            // 16 of 20 statements.
            "All files        |      80 |",
            "  Unused.luau    |       0 |      100 |     100 |       0 | 1-2",
            "coverage for statements (80%) is below the threshold (90%)",
        ],
    );
    project
        .evi(&["test", "--no-coverage"])
        .expect(0, &["Tests  2 passed (2)"]);
}

const SCRIPT_TIMEOUT: &str = "Script timeout: exhausted allowed execution time";

#[test]
fn a_test_that_never_yields_fails_without_the_rest() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "endless",
        &[
            (
                "src/shared/Endless.spec.luau",
                &spec(
                    "describe(\"a loop\", function()\n    \
                     it(\"never ends\", function()\n        while true do end\n    end)\n    \
                     it(\"comes after\", function() end)\nend)",
                ),
            ),
            (
                "src/shared/Quick.spec.luau",
                &spec("it(\"still runs\", function() end)"),
            ),
        ],
    );
    let run = project.evi(&["test", "--script-timeout", "2"]);
    run.expect(
        1,
        &[
            "This ran for 2 seconds without a yield",
            "FAIL  src/shared/Endless.spec.luau > a loop > never ends",
            SCRIPT_TIMEOUT,
            "src/shared/Endless.spec.luau:5",
            "Test Files  1 failed | 1 passed (2)",
            "Tests  1 failed | 2 passed (3)",
        ],
    );
    // Only the failed test says it, not the Output as well.
    assert_eq!(run.text.matches(SCRIPT_TIMEOUT).count(), 1, "{}", run.text);
}

#[test]
fn hooks_and_files_that_never_yield_fail_too() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "endless-files",
        &[
            (
                "src/shared/Hook.spec.luau",
                &spec(
                    "JestGlobals.beforeAll(function()\n    task.wait()\n    while true do end\nend)\n\
                     it(\"needs the hook\", function() end)",
                ),
            ),
            ("src/shared/Load.spec.luau", "while true do end\n"),
            (
                "src/shared/Slow.spec.luau",
                &spec(
                    "it(\"runs into Jest's own limit\", function()\n    task.wait(2)\nend, 500)\n\
                     it(\"still runs\", function() end)",
                ),
            ),
        ],
    );
    project.write("evi.toml", "[test]\nscript_timeout = 2\n");
    project.evi(&["test"]).expect(
        1,
        &[
            "FAIL  src/shared/Hook.spec.luau > needs the hook",
            "FAIL  src/shared/Load.spec.luau\nThe file could not run, so none of its tests did.\n\n\
             Script timeout",
            "Exceeded timeout of 500 ms for a test",
            "Tests  2 failed | 1 passed (3)",
        ],
    );
}

#[test]
fn quick_tests_can_take_long_together() {
    if !has_rustudio() {
        return;
    }
    // Together they take longer than a script gets.
    let project = Project::new(
        "long",
        &[(
            "src/shared/Long.spec.luau",
            &spec(
                "for part = 1, 4 do\n    it(\"part \" .. part, function()\n        \
                 local started = os.clock()\n        \
                 while os.clock() - started < 1.5 do end\n    end)\nend",
            ),
        )],
    );
    project
        .evi(&["test", "--script-timeout", "3"])
        .expect(0, &["Tests  4 passed (4)"]);
}

#[test]
fn a_slow_test_gets_longer_than_in_roblox() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "slow",
        &[(
            "src/shared/Slow.spec.luau",
            &spec(
                "it(\"takes 12 seconds\", function()\n    local started = os.clock()\n    \
                 while os.clock() - started < 12 do end\nend)",
            ),
        )],
    );
    project.evi(&["test"]).expect(0, &["Tests  1 passed (1)"]);
}

#[test]
fn tests_resolve_folder_and_package_aliases() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "aliases",
        &[
            (
                "src/shared/Math.luau",
                "return { add = function(a, b) return a + b end }\n",
            ),
            (
                "Packages/Double.lua",
                "return function(x) return x * 2 end\n",
            ),
            (
                "src/shared/Alias.spec.luau",
                &spec(
                    "local Math = require(\"@shared/Math\")\n\
                     local Double = require(\"@Double\")\n\
                     it(\"resolves aliases\", function()\n\
                         expect(Double(Math.add(2, 3))).toBe(10)\n\
                     end)",
                ),
            ),
        ],
    );
    project.write(
        "default.project.json",
        r#"{ "name": "test", "tree": { "$className": "DataModel",
            "ReplicatedStorage": {
                "Shared": { "$path": "src/shared" },
                "Packages": { "$path": "Packages" }
            },
            "ServerScriptService": { "Server": { "$path": "src/server" } } } }"#,
    );
    project.evi(&["test"]).expect(0, &["Tests  1 passed (1)"]);
}

#[test]
fn the_projects_own_jest_globals_win() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "own-globals",
        &[
            (
                "src/shared/testing.luau",
                "return { name = \"alias\", it = require(\"@Jest\").it }\n",
            ),
            (
                "src/shared/Own.spec.luau",
                "local JestGlobals = require(\"@JestGlobals\")\n\
                 JestGlobals.it(\"runs\", function()\n    \
                 print(\"from:\", JestGlobals.name or \"Jest\")\nend)\n",
            ),
        ],
    );
    project.evi(&["test"]).expect(0, &["from: Jest"]);

    // Its Wally package, next to evi's Jest.
    let tree = project.read("default.project.json");
    project.write(
        "default.project.json",
        &tree.replace(
            "\"Shared\"",
            "\"DevPackages\": { \"$path\": \"DevPackages\" }, \"Shared\"",
        ),
    );
    project.write("DevPackages/JestGlobals.lua", "error(\"never loaded\")\n");
    project.evi(&["test"]).expect(0, &["from: Jest"]);

    project.write(
        "evi.toml",
        "[aliases]\nJestGlobals = \"src/shared/testing\"\n\
         Jest = \"@game/ReplicatedStorage/DevPackages/JestGlobals\"\n",
    );
    project.evi(&["test"]).expect(0, &["from: alias"]);
}

#[test]
fn parallel_workers_merge_results_coverage_and_snapshots() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "parallel-workers",
        &[
            (
                "src/shared/Ops.luau",
                "local Ops = {}\n\nfunction Ops.add(a: number, b: number): number\n    return a + b\nend\n\n\
                 function Ops.sub(a: number, b: number): number\n    return a - b\nend\n\nreturn Ops\n",
            ),
            (
                "src/shared/Alpha.spec.luau",
                &spec(
                    "local Ops = require(ReplicatedStorage.Shared.Ops)\n\
                     it(\"adds\", function()\n    \
                         expect(Ops.add(2, 3)).toBe(5)\n    \
                         expect({ op = \"add\", value = 5 }).toMatchSnapshot()\n\
                     end)",
                ),
            ),
            (
                "src/shared/Beta.spec.luau",
                &spec(
                    "local Ops = require(ReplicatedStorage.Shared.Ops)\n\
                     it(\"subtracts\", function()\n    \
                         expect(Ops.sub(7, 4)).toBe(3)\n    \
                         expect({ op = \"sub\", value = 3 }).toMatchSnapshot()\n\
                     end)",
                ),
            ),
        ],
    );
    let run = project.evi(&["test", "--workers", "2", "--coverage"]);
    run.expect(
        0,
        &[
            "Test Files  2 passed (2)",
            "Tests  2 passed (2)",
            "Snapshots  2 written (2)",
            "2 workers",
            "Ops.luau  |     100 |",
        ],
    );
    // In the order that they were done in.
    for file in ["src/shared/Alpha.spec.luau", "src/shared/Beta.spec.luau"] {
        assert_eq!(run.text.matches(file).count(), 1, "{}", run.text);
    }
    assert!(
        project
            .read("src/shared/__snapshots__/Alpha.spec.snap.luau")
            .contains("add")
    );
    assert!(
        project
            .read("src/shared/__snapshots__/Beta.spec.snap.luau")
            .contains("sub")
    );
    project
        .evi(&["test", "--workers", "2"])
        .expect(0, &["Snapshots  2 passed (2)", "2 workers"]);
}

#[test]
fn several_workers_follow_jest_configs() {
    if !has_rustudio() {
        return;
    }
    let check = spec("it(\"is set up\", function() expect(_G.name).toMatchSnapshot() end)");
    let project = Project::new(
        "parallel-configs",
        &[
            (
                "src/shared/ui/jest.config.luau",
                "return {\n    displayName = \"ui\",\n    testMatch = { \"**/*.check\" },\n    \
                 setupFiles = { script.Parent.setup },\n}\n",
            ),
            (
                "src/shared/ui/setup.luau",
                "_G.name = \"set up\"\nreturn nil\n",
            ),
            ("src/shared/ui/A.check.luau", &check),
            ("src/shared/ui/B.check.luau", &check),
            ("src/shared/ui/C.spec.luau", "error(\"not a test\")\n"),
            (
                "src/shared/rules/jest.config.luau",
                "return { displayName = \"rules\" }\n",
            ),
            (
                "src/shared/rules/D.spec.luau",
                &spec("it(\"works\", function() expect(_G.name).toBeNil() end)"),
            ),
            (
                "src/shared/rules/E.spec.luau",
                &spec("it(\"fails\", function() expect(1).toBe(2) end)"),
            ),
        ],
    );
    let parts = [
        "[ui] ✓ src/shared/ui/A.check.luau",
        "[ui] ✓ src/shared/ui/B.check.luau",
        "[rules] ✓ src/shared/rules/D.spec.luau",
        "[rules] ❯ src/shared/rules/E.spec.luau",
        "Test Files  1 failed | 3 passed (4)",
        "2 workers",
    ];
    let first = project.evi(&["test", "-j", "2"]);
    first.expect(1, &parts).expect(1, &["Snapshots  2 written"]);
    for name in ["A", "B"] {
        assert!(
            project
                .read(&format!(
                    "src/shared/ui/__snapshots__/{name}.check.snap.luau"
                ))
                .contains("set up")
        );
    }
    let second = project.evi(&["test", "-j", "2", "--ci"]);
    second.expect(1, &parts).expect(1, &["Snapshots  2 passed"]);

    // Only one worker can count how many tests failed.
    project.write(
        "src/shared/rules/jest.config.luau",
        "return { displayName = \"rules\", bail = 1 }\n",
    );
    let run = project.evi(&["test", "-j", "2"]);
    assert!(!run.text.contains("workers"), "{}", run.text);
}

#[test]
fn workers_share_the_time_that_files_take() {
    if !has_rustudio() {
        return;
    }
    let file = |lines: usize| {
        spec(&format!(
            "it(\"runs\", function()\n    \
             print(script.Name, \"in\", _G.__EVI_TEST_WORKER.index)\nend)\n{}",
            "-- More to read.\n".repeat(lines)
        ))
    };
    let project = Project::new(
        "times",
        &[
            ("src/shared/A.spec.luau", &file(300)),
            ("src/shared/B.spec.luau", &file(200)),
            ("src/shared/C.spec.luau", &file(150)),
            ("src/shared/D.spec.luau", &file(1)),
        ],
    );
    // By size at first.
    project.evi(&["test", "-j", "2"]).expect(
        0,
        &[
            "A.spec in 1",
            "B.spec in 2",
            "C.spec in 2",
            "Tests  4 passed (4)",
        ],
    );
    let times = project.times("test");
    let remembered = fs::read_to_string(&times).unwrap();
    assert!(
        remembered.contains("src/shared/D.spec.luau"),
        "{remembered}"
    );

    // One small file takes the longest. B is new, and C has the most time for its size.
    fs::write(
        &times,
        r#"{ "files": { "src/shared/A.spec.luau": 100, "src/shared/C.spec.luau": 200,
            "src/shared/D.spec.luau": 5000 } }"#,
    )
    .unwrap();
    project.evi(&["test", "-j", "2"]).expect(
        0,
        &[
            "D.spec in 1",
            "A.spec in 2",
            "C.spec in 2",
            "Tests  4 passed (4)",
        ],
    );
}

/// A project with a test file that workers can share.
fn split_project(name: &str, body: &str) -> Project {
    Project::new(
        name,
        &[
            ("evi.toml", "[test]\nsplit = [\"src/shared/*.spec.luau\"]\n"),
            ("src/shared/Long.spec.luau", &spec(body)),
            (
                "src/shared/Lib.luau",
                "local Lib = {}\nfunction Lib.first() return 1 end\n\
                 function Lib.second() return 2 end\nreturn Lib\n",
            ),
        ],
    )
}

#[test]
fn workers_can_share_a_test_file() {
    if !has_rustudio() {
        return;
    }
    let project = split_project(
        "split",
        "local Lib = require(ReplicatedStorage.Shared.Lib)\n\
         local function where(what)\n    \
             local worker = _G.__EVI_TEST_WORKER\n    \
             print(what, \"in\", if worker then worker.index else 0)\n\
         end\n\
         describe(\"game\", function()\n    \
             JestGlobals.beforeAll(function() where(\"setup\") task.wait(0.2) end)\n    \
             describe(\"first\", function()\n        \
                 it(\"a\", function() where(\"a\") task.wait(0.1) expect(Lib.first()).toBe(1) end)\n        \
                 it(\"b\", function() where(\"b\") expect(Lib.first()).toBe(1) end)\n    \
             end)\n    \
             it(\"c\", function() where(\"c\") expect(Lib.second()).toBe(2) end)\n    \
             it.skip(\"d\", function() where(\"d\") end)\n\
         end)",
    );
    // evi doesn't know yet what's in the file.
    let first = project.evi(&["test", "-j", "2"]);
    first.expect(
        0,
        &["setup in 0", "c in 0", "Tests  3 passed | 1 skipped (4)"],
    );
    let times: Value =
        serde_json::from_str(&fs::read_to_string(project.times("test")).unwrap()).unwrap();
    let split = &times["split"]["src/shared/Long.spec.luau"];
    assert!(split["setup"].as_f64().unwrap() >= 100.0, "{times}");
    assert!(
        split["blocks"]["first"].as_f64().unwrap() >= 100.0,
        "{times}"
    );
    assert_eq!(split["blocks"].as_object().unwrap().len(), 3, "{times}");
    // Sharing something this short would only take longer.
    project
        .evi(&["test", "-j", "2"])
        .expect(0, &["setup in 0", "Tests  3 passed | 1 skipped (4)"]);

    project.remember_blocks("test", "src/shared/Long.spec.luau", &["first", "c"]);
    let run = project.evi(&["test", "--verbose"]);
    run.expect(
        0,
        &[
            "setup in 1",
            "setup in 2",
            "c in 1",
            "a in 2",
            "b in 2",
            "Test Files  1 passed (1)",
            "Tests  3 passed | 1 skipped (4)",
            "2 workers",
        ],
    );
    assert!(!run.text.contains("d in"), "{}", run.text);
    let results = &run.text[run.text.find("✓ src/shared/Long.spec.luau").expect("file")..];
    let places: Vec<_> = ["✓ a", "✓ b", "✓ c", "↓ d"]
        .iter()
        .map(|title| results.find(title))
        .collect();
    assert!(places.is_sorted() && places[0].is_some(), "{}", run.text);

    // evi has its own times for coverage.
    let calls = || -> Vec<String> {
        let lcov = project.read("coverage/lcov.info");
        let calls = lcov.lines().filter(|line| line.starts_with("FNDA:"));
        calls.map(str::to_string).collect()
    };
    project
        .evi(&["test", "--coverage"])
        .expect(0, &["setup in 0"]);
    let whole = calls();
    assert_eq!(whole.len(), 2, "{whole:?}");
    project.remember_blocks(
        "test/coverage",
        "src/shared/Long.spec.luau",
        &["first", "c"],
    );
    project
        .evi(&["test", "--coverage"])
        .expect(0, &["setup in 2", "2 workers"]);
    assert_eq!(calls(), whole);

    // A name pattern can leave little to share.
    project.remember_blocks("test", "src/shared/Long.spec.luau", &["first", "c"]);
    let run = project.evi(&["test", "-t", "first a"]);
    run.expect(0, &["a in 0", "Tests  1 passed | 3 skipped (4)"]);
}

#[test]
fn a_shared_file_reports_failures_and_new_tests_once() {
    if !has_rustudio() {
        return;
    }
    let file = "src/shared/Long.spec.luau";
    let project = split_project(
        "split-failures",
        "it(\"one\", function() end)\n\
         it(\"two\", function() expect(1).toBe(2) end)\n\
         it(\"new\", function() end)",
    );
    project
        .evi(&["test"])
        .expect(1, &["Tests  1 failed | 2 passed (3)"]);
    // The other worker has none of the tests that are there now.
    fs::create_dir_all(project.cache().join("evi/test")).unwrap();
    project.write(
        "src/shared/Other.spec.luau",
        &spec("it(\"works\", function() end)"),
    );
    project.evi(&["test"]);
    for known in [&["one", "two"][..], &["gone", "one"], &["gone", "lost"]] {
        project.remember_blocks("test", file, known);
        let run = project.evi(&["test", "-j", "2"]);
        run.expect(
            1,
            &[
                "src/shared/Long.spec.luau > two",
                "Test Files  1 failed | 1 passed (2)",
                "Tests  1 failed | 3 passed (4)",
                "2 workers",
            ],
        );
        assert_eq!(run.text.matches("FAIL").count(), 1, "{}", run.text);
    }

    project.write(file, "error(\"broken file\")\n");
    project.remember_blocks("test", file, &["one", "two"]);
    let run = project.evi(&["test"]);
    run.expect(1, &["broken file", "Test Files  1 failed | 1 passed (2)"]);
    assert_eq!(run.text.matches("FAIL").count(), 1, "{}", run.text);
}

#[test]
fn a_shared_file_has_the_same_snapshots_as_a_whole_one() {
    if !has_rustudio() {
        return;
    }
    let file = "src/shared/Long.spec.luau";
    let snapshot = "src/shared/__snapshots__/Long.spec.snap.luau";
    let body = |two: usize, tests: &[usize]| {
        tests
            .iter()
            .map(|test| {
                let value = if *test == 2 { two } else { *test };
                format!(
                    "it(\"test {test}\", function() expect({{ value = {value} }}).toMatchSnapshot() \
                     expect({value}).toMatchSnapshot(\"hint\") end)\n"
                )
            })
            .collect::<String>()
    };
    let project = split_project("split-snapshots", &body(2, &[1, 2, 10]));
    let whole = |args: &[&str]| {
        let mut args = args.to_vec();
        args.extend(["-j", "1"]);
        project.evi(&args)
    };
    let shared = |args: &[&str]| {
        project.remember_blocks("test", file, &["test 1", "test 2", "test 10"]);
        let run = project.evi(&[args, &["-j", "3"]].concat());
        assert!(run.text.contains("workers"), "{}", run.text);
        run
    };

    whole(&["test"]).expect(0, &["Snapshots  6 written (6)"]);
    let expected = project.read(snapshot);
    fs::remove_file(project.0.join(snapshot)).unwrap();
    shared(&["test"]).expect(0, &["Snapshots  6 written (6)"]);
    assert_eq!(project.read(snapshot), expected);
    shared(&["test"]).expect(0, &["Snapshots  6 passed (6)"]);
    assert_eq!(project.read(snapshot), expected);

    // Two of the snapshots change, and two are for a test that's gone. The failure
    // keeps Jest from getting to the third.
    project.write(file, &spec(&body(7, &[1, 2])));
    whole(&["test"]).expect(1, &["Tests  1 failed | 1 passed (2)", "3 obsolete"]);
    shared(&["test"]).expect(1, &["Tests  1 failed | 1 passed (2)", "3 obsolete"]);
    assert_eq!(project.read(snapshot), expected);
    whole(&["test", "-u"]).expect(0, &["2 updated"]);
    let updated = project.read(snapshot);
    assert!(!updated.contains("test 10"), "{updated}");
    project.write(snapshot, &expected);
    shared(&["test", "-u"]).expect(0, &["2 updated"]);
    assert_eq!(project.read(snapshot), updated);

    // None are left.
    project.write(
        file,
        &spec("it(\"test 1\", function() end)\nit(\"test 2\", function() end)"),
    );
    shared(&["test", "-u"]).expect(0, &["Tests  2 passed (2)"]);
    assert!(!project.0.join(snapshot).exists());
}

#[test]
fn a_simulated_clock_does_not_wait_in_real_time() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "simulated",
        &[(
            "src/shared/Slow.spec.luau",
            &spec(
                "local started = os.time()\n\
                 it(\"waits\", function()\n    \
                     local before = os.clock()\n    \
                     expect(task.wait(300)).toBeCloseTo(300, 0)\n    \
                     expect(os.clock() - before).toBeCloseTo(300, 0)\n    \
                     expect(os.time() - started).toBeGreaterThan(298)\n    \
                     print(\"it is\", os.time())\n\
                 end, 400000)\n\
                 it(\"never yields\", function() while true do end end)",
            ),
        )],
    );
    let started = SystemTime::now();
    let run = project.evi(&[
        "test",
        "--simulated-fps",
        "30",
        "--timeout",
        "400",
        "--script-timeout",
        "2",
    ]);
    run.expect(1, &["Script timeout", "Tests  1 failed | 1 passed (2)"]);
    assert!(started.elapsed().unwrap().as_secs() < 120, "{}", run.text);
    // It starts at the real time.
    let time: u64 = run
        .text
        .split("it is ")
        .nth(1)
        .and_then(|text| text.split_whitespace().next())
        .and_then(|time| time.parse().ok())
        .expect("a time");
    let real = started.duration_since(UNIX_EPOCH).unwrap().as_secs();
    assert!((real + 298..real + 420).contains(&time), "{time} at {real}");

    // evi remembers how long the tests really take, to share them out by that.
    project.write(
        "src/shared/Slow.spec.luau",
        &spec(
            "it(\"waits\", function() task.wait(300) end, 400000)\n\
             it(\"works\", function() for _ = 1, 1e8 do end end)",
        ),
    );
    project.write("evi.toml", "[test]\nsplit = [\"**\"]\nsimulated_fps = 30\n");
    let run = project.evi(&["test", "--timeout", "400", "--verbose"]);
    run.expect(0, &["Tests  2 passed (2)"]);
    assert!(!run.text.contains("evi:mark"), "{}", run.text);
    let times = fs::read_to_string(project.times("test/simulated")).unwrap();
    let times: Value = serde_json::from_str(&times).unwrap();
    let file = times["files"]["src/shared/Slow.spec.luau"]
        .as_f64()
        .unwrap();
    assert!((100.0..120_000.0).contains(&file), "{times}");
    let blocks = &times["split"]["src/shared/Slow.spec.luau"]["blocks"];
    assert!(blocks["waits"].as_f64().unwrap() <= file, "{times}");
}

#[test]
fn files_are_listed_as_soon_as_they_are_done() {
    if !has_rustudio() {
        return;
    }
    let slow = "it(\"waits\", function() task.wait(4) end)";
    let project = Project::new(
        "live",
        &[
            (
                "src/shared/Fast.spec.luau",
                &spec("it(\"runs\", function() end)"),
            ),
            ("src/shared/Slow.spec.luau", &spec(slow)),
        ],
    );
    let mut evi = project
        .command(&["test", "-j", "2"], ("NO_COLOR", "1"))
        .stdout(Stdio::piped())
        .spawn()
        .expect("run evi");
    let mut lines = BufReader::new(evi.stdout.take().expect("stdout is piped")).lines();
    let mut next = || lines.next().expect("more output").expect("read output");
    let start: Vec<String> = (0..3).map(|_| next()).collect();
    assert!(
        start[2].starts_with(" ✓ src/shared/Fast.spec.luau (1 test"),
        "{start:?}"
    );
    assert!(
        evi.try_wait().expect("wait for evi").is_none(),
        "it is over"
    );
    let rest: String = std::iter::from_fn(|| lines.next()?.ok())
        .map(|line| line + "\n")
        .collect();
    assert!(evi.wait().expect("wait for evi").success(), "{rest}");
    assert!(rest.starts_with(" ✓ src/shared/Slow.spec.luau"), "{rest}");
    assert!(rest.contains("Tests  2 passed (2)"), "{rest}");
    assert!(!rest.contains("Fast.spec.luau"), "{rest}");
    assert!(
        !rest.contains("evi:live") && !rest.contains('\x1b'),
        "{rest}"
    );
}

#[test]
fn a_run_that_gets_stuck_keeps_the_files_before() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "stuck-later",
        &[
            (
                "src/shared/Fails.spec.luau",
                &spec("it(\"fails\", function() expect(1).toBe(2) end)"),
            ),
            (
                "src/shared/Stuck.spec.luau",
                &spec("it(\"waits\", function() task.wait(60) end, 60000)"),
            ),
        ],
    );
    project.evi(&["test", "-j", "1", "--timeout", "3"]).expect(
        1,
        &[
            " ❯ src/shared/Fails.spec.luau (1 test | 1 failed",
            "src/shared/Fails.spec.luau > fails",
            "Expected: 2",
            "Tests  1 failed (1)",
            "src/shared/Stuck.spec.luau > waits was still running",
        ],
    );
}

#[test]
fn a_stuck_worker_does_not_hide_what_the_others_found() {
    if !has_rustudio() {
        return;
    }
    let project = Project::new(
        "stuck-worker",
        &[
            ("src/shared/Unused.luau", "return {}\n"),
            (
                "src/shared/Fails.spec.luau",
                &spec("it(\"fails\", function() expect(1).toBe(2) end)"),
            ),
            (
                "src/shared/Stuck.spec.luau",
                &spec("it(\"waits\", function() task.wait(60) end, 60000)"),
            ),
        ],
    );
    let run = project.evi(&["test", "-j", "2", "--timeout", "3", "--coverage"]);
    run.expect(
        1,
        &[
            "src/shared/Fails.spec.luau > fails",
            "Tests  1 failed (1)",
            "did not finish within 3 seconds",
            "src/shared/Stuck.spec.luau > waits was still running",
        ],
    );
    // It would miss what the stuck worker ran.
    assert!(!run.text.contains("Coverage report"), "{}", run.text);
}
