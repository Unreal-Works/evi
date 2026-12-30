# Commands

`evi help <command>` shows the same in your terminal.

These work with every command:

- `-c`, `--config <FILE>`: use this file instead of `evi.toml`.
- `-v`, `--verbose`: say more about what evi does.

Where a command takes `-- <ARGS>`, what comes after `--` goes to the tool below it.

## evi init

Make `evi.toml` and a small game to start from. See [Start a project](start.md).

- `--force`: replace an `evi.toml` that is already there.
- `--minimal`: only write `evi.toml`.

## evi dev

Serve the project to Studio. See [Develop in Studio](dev.md).

- `--open`: open Studio, also when `studio.auto_open` is false.
- `--no-open`: don't open it, and Rustudio [in the browser](rustudio.md#in-the-browser)
  neither.
- `--no-syncback`: don't write changes from Studio to your files.
- `--port <PORT>`: use this port instead of `bridge.listen_port`.

## evi build

Build a place or model for players, without
[development files](start.md#leave-out-development-files). Takes `-- <ARGS>` for Rojo.

- `-p`, `--project <FILE>`: the project file, instead of `project.rojo_project`.
- `-o`, `--output <FILE>`: a `.rbxl`, `.rbxlx`, `.rbxm` or `.rbxmx` file, instead of
  `project.build_output`.
- `--local`: keep development files, and allow
  [assets](assets.md#building-a-place-for-players) that only work on this computer.

## evi run

Run a Luau script in the game with [Rustudio](rustudio.md):
`evi run scripts/hello.luau`.

- `--client`: run it for the player instead of on the server.
- `--place <FILE>`: use this place instead of building the project.
- `-p`, `--project <FILE>`: the project file to build.
- `--timeout <SECONDS>`: stop after this long. 60 by default.
- `--render`: draw frames too, without a window. Needs a graphics card or software
  Vulkan.

## evi test

Run the tests: `evi test [FILTERS]`. A filter is a file, a directory, or a pattern for
paths. See [Test](test.md).

- `-t`, `--test-name-pattern <PATTERN>`: only tests whose full name matches.
- `-u`, `--update-snapshot`: rewrite snapshots that changed and remove those that no
  test uses.
- `--ci`: fail on missing snapshots. On by default when `CI` is set.
- `--pass-with-no-tests`: don't fail when there are no tests.
- `--coverage`: collect coverage.
- `--no-coverage`: don't, whatever `evi.toml` says.
- `--coverage-directory <DIR>`: where the coverage files go.
- `--coverage-reporters <REPORTERS>`: `text`, `text-summary`, `lcov`, `json` or
  `json-summary`, separated by commas.
- `--jest <JEST>`: use [another Jest](test.md#another-jest).
- `--run-scripts`: run the game's own scripts too, with a player.
- `--player`: have a player in the game, whatever `evi.toml` says.
- `--no-player`: don't have one.
- `-p`, `--project <FILE>`: the project file.
- `--timeout <SECONDS>`: stop after this long, instead of `test.timeout`.
- `--script-timeout <SECONDS>`: stop a test that goes this long without a yield, instead of
  `test.script_timeout`.
- `-j`, `--workers <COUNT>`: number of
  [Rustudio workers](test.md#parallel-workers) to run in parallel. By default, larger
  suites get several.
- `--simulated-fps <FPS>`: run the game on a
  [simulated clock](test.md#simulated-clock) with this many steps a second.

## evi check

Run fmt, lint and analyze. See [Check your code](check.md).

- `--fix`: fix the formatting instead of only checking it.

## evi fmt

Format Luau files. Takes `-- <PATHS>`.

- `--check`: only report what isn't formatted.

## evi lint

Look for likely mistakes. Takes `-- <PATHS>`.

## evi analyze

Check types. Takes `-- <PATHS>`.

- `--sourcemap <FILE>`: use this sourcemap instead of a fresh, temporary one.

## evi add

Add packages: `evi add scope/name`, `scope/name@version` or the URL of a Git repository.
Makes a `wally.toml` if there is none. See [Packages](packages.md).

- `--dev`: to `dev-dependencies`.
- `--server`: to `server-dependencies`.
- `--name <NAME>`: another name in `wally.toml`, for one package at a time.
- `--rev <REV>`: a tag, branch or commit of the Git repository.
- `--path <PATH>`: the folder of the package in the Git repository.
- `--no-sync`: only change `wally.toml`.

## evi remove

Remove packages, by their name in `wally.toml`, by `scope/name` or by the URL of a Git
repository.

- `--dev`: from `dev-dependencies`.
- `--server`: from `server-dependencies`.
- `--no-sync`: only change `wally.toml`.

## evi sync

Install the packages. Makes a `wally.toml` if there is none, except with `--locked`.

- `--locked`: fail if a lockfile is missing or out of date.

## evi lock

Update `wally.lock`, and the commits in `evi.lock`, without installing anything.
Makes a `wally.toml` if there is none, except with `--check`.

- `-U`, `--upgrade`: allow newer versions of all packages.
- `-P`, `--upgrade-package <PACKAGE>`: allow newer versions of this one.
- `--check`: only check that it is up to date.

## evi rbx

Bring Roblox up to date with the project. See [Roblox](rbx.md).

### evi rbx check

Show what a sync would change. Fails when there is something.

- `--env <ENV>`: do it for [a copy of the game](rbx.md#a-copy-of-the-game-for-testing).

### evi rbx sync

Show what is different, ask, and change it on Roblox.

- `--env <ENV>`: do it for [a copy of the game](rbx.md#a-copy-of-the-game-for-testing).
- `-y`, `--yes`: don't ask.
- `--allow-paid-badges`: pay 100 Robux for each badge past the 5 free ones of the day.

### evi rbx import

Add what a game already has on Roblox to `evi.toml`. See
[A game that exists already](rbx.md#a-game-that-exists-already).

- `--universe <UNIVERSE>`: the game, if `evi.toml` has no `rbx.universe` yet.

### evi rbx publish

Build the game and publish it: `evi rbx publish [PLACES]`. A place is its name under
`[rbx.places]`, or `start` for the main one. Without any, it publishes the main place
and those with a `project` or `file`. See [Publishing](rbx.md#publishing).

- `--env <ENV>`: do it for [a copy of the game](rbx.md#a-copy-of-the-game-for-testing).
- `-y`, `--yes`: don't ask.

## evi plugin

`evi plugin install` puts evi's plugin into Studio. `evi plugin uninstall` removes it.

## evi lsp

Start the language server for [your editor](editor.md).

## evi tool

Run a tool in evi directly: `evi tool rojo fmt-project`. The tools are `rojo`, `selene`,
`wally`, `luau-lsp` and `stylua`. `evi tool rojo -- --help` shows what one can do.

## evi rustudio

Run [Rustudio](rustudio.md) with your own arguments: `evi rustudio --stats game.rbxl`.
