# Test

`evi test` runs the project's [Jest Roblox](https://roblox.github.io/jest-roblox/)
tests without opening Studio. It needs [Rustudio](rustudio.md#install). Jest is
bundled, so a test only has to require it:

```lua
local JestGlobals = require("@JestGlobals")
local expect = JestGlobals.expect
local it = JestGlobals.it

it("adds", function()
	expect(1 + 1).toBe(2)
end)
```

Save it as `src/shared/add.spec.luau`, then:

```sh
evi test                      # every *.spec.luau and *.test.luau
evi test src/shared -t adds   # some files, some tests
evi test --coverage           # table in the terminal and coverage/lcov.info
```

Tests run on the server. The game's own scripts stay off, so that they don't get in
the way. `--run-scripts` turns them on.

There is no player either, unless the game's scripts run. Tests that need one, such as
those that ask a client something, can have it without the scripts:

```toml
[test]
player = true
```

[examples/testing](https://github.com/Unreal-Works/evi/tree/master/examples/testing) is
a small project to try it on.
[examples/demo](https://github.com/Unreal-Works/evi/tree/master/examples/demo) is a full
game that uses it. Run `evi sync` there first to install its packages.

## Results while it runs

Each file is listed as soon as it is done. In a terminal, the files that are still
running follow below, with how many of their tests are over and any test that takes
longer than a second.

What went wrong comes at the end, below what the game printed. If the run gets stuck or
Rustudio crashes, the files that were done by then still count.

## Snapshots

`toMatchSnapshot` writes its snapshots to `__snapshots__` next to the test. Commit
them. After a change that you meant to make, update them:

```sh
evi test -u
```

With `--ci`, a missing snapshot fails the test instead of being written. That is the
default where the `CI` environment variable is set, as on GitHub Actions.

## Parallel workers

evi splits larger suites between several Rustudios, also when they have a
`jest.config.luau`. Each is a game of its own, so test files can't rely on what another
file left behind. `-j` or [`workers`](config.md#tests-and-coverage) sets how many there
are, and `-j 1` runs everything in one.

All get about the same amount of work. For that, evi remembers how long each test file
took, in its cache folder outside of the project. On the first run, such as on a new CI
runner, it goes by the size of the files.

### Share a long test file

The run can't get shorter than its longest file, unless several workers share it:

```toml
[test]
split = ["tests/integration/*.spec.luau"]
```

evi then gives each worker some of the `describe` blocks and tests at the top of the
file, or those inside if a single `describe` has everything. They can't rely on each
other anymore, because they may run in different games. Each worker loads the file and
runs its `beforeAll` for itself, so this pays off when the tests take longer than that and
there are cores to spare. With only two, it often changes nothing.

It starts with the second run, since evi has to know how long each block takes. Files
with less than 2 seconds of tests stay whole, and so do all files with `-t`. In CI,
[keep the times](ci.md#keep-the-test-times) between runs.

### Bail

A config with `bail` always gets one worker, because the others wouldn't know when to
stop.

## Time limits

A test that runs for 30 seconds without a yield, such as `task.wait()`, is stopped and
fails. The rest still run. evi yields between tests, so many quick tests can take longer
than that together. [`script_timeout`](config.md#tests-and-coverage) changes the limit.
In Roblox itself it is 10 seconds.

A run that isn't done after 60 seconds stops too, and evi names the test that was
still running. [`timeout`](config.md#tests-and-coverage) changes how long a run can take.

## Simulated clock

Tests that wait for the game, such as for an enemy to walk somewhere, normally wait in
real time. With a simulated clock, the game goes as fast as the computer allows:

```toml
[test]
simulated_fps = 60
```

Every step moves the game ahead by a 60th of a second, however long it really takes.
`task.wait`, `os.clock`, tweens and physics all follow. Fewer steps are less work, but
the game has to cope with a lower frame rate.

Try it before you keep it. A game that is already busy all the time gets slower instead,
because it can't skip a step to keep up.

`timeout` counts game time then. The results show about how long the tests really took.

## Jest's options

Jest's own options go in a `jest.config.luau` next to the tests:

```lua
return {
	displayName = "shared",
	testMatch = { "**/*.check" },
}
```

The rest is in [`evi.toml`](config.md#tests-and-coverage).

## Another Jest

evi adds Jest only to the temporary place that it tests, never to the project or to
`evi build`. If the place already has a Jest, for example from Wally, evi uses that
one. Tests require `@JestGlobals` either way.

evi's Jest is version 3.21 with a few
[fixes](https://github.com/Unreal-Works/evi/tree/master/vendor/jest-roblox/patches) that
Roblox hasn't released. Without them, `toStrictEqual` fails for equal strings and
`Vector3`s, for example.

`jest` picks another:

```toml
[test]
jest = "game.ReplicatedStorage.DevPackages.Jest"
```

It can be a path in the game like this one, a model file, a project file, a directory,
or `"bundled"` for evi's own.

`jest_path` changes where evi puts the bundled Jest (or a file passed to `jest`), in
case the game has something else in `ReplicatedStorage.Jest`. The first entry is a
service and the last is the name of the folder:

```toml
[test]
jest_path = ["ReplicatedStorage", "DevPackages", "Jest"]
```

## Coverage

Turn it on for every run, and fail the run when it gets too low:

```toml
[test.coverage]
enabled = true
include = ["src/shared/**"]
exclude = ["src/shared/generated/**"]

[test.coverage.threshold]
statements = 80
```

Without `include`, the report only lists files that a test loads. With it, the rest of
the matching files count too, at 0%.

These comments leave code out:

```lua
-- cov ignore next
-- cov ignore if
-- cov ignore else
```

`next` is for the statement below it. `if` and `else` go above an `if` statement and
leave out that part of it.

## Colors

The output has colors in a terminal. Set `NO_COLOR=1` to turn them off, or
`CLICOLOR_FORCE=1` to keep them where evi sees no terminal, such as in GitHub Actions.
