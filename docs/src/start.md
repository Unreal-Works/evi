# Start a project

```sh
mkdir my-game
cd my-game
evi init
```

This makes `evi.toml` and a small game to start from:

```text
evi.toml               settings for evi
default.project.json   which folder goes where in the game
src/client             scripts that run for each player
src/server             scripts that run on the server
src/shared             modules for both
src/workspace          parts and models
assets                 images and sounds
```

It also writes a `.gitignore`, and settings for [VS Code](editor.md). Then open the game in Studio:

```sh
evi dev --open
```

[Develop in Studio](dev.md) has the rest, and [Assets](assets.md) is about images and
sounds.

## Use evi in a project you have

Run `evi init` in it. evi finds the Rojo project file, puts its name in `evi.toml`,
and leaves everything else alone. If your code isn't in `src`, change `src_dirs`:

```toml
[project]
src_dirs = ["src", "lib"]
```

`evi init --force` replaces an `evi.toml` that is already there. `--minimal` writes
nothing but `evi.toml`.

If the game is on Roblox already, [`evi rbx import`](rbx.md#a-game-that-exists-already)
adds its passes, products and settings to `evi.toml`.

evi also works without an `evi.toml`. It then uses the [defaults](config.md).

## Bring in a place

Rojo's `syncback` turns a place from Studio into files, wherever the project file has
a `$path` for them:

```sh
# Only count the changes
evi tool rojo syncback default.project.json --input game.rbxl --dry-run

# Asks, then writes them
evi tool rojo syncback default.project.json --input game.rbxl
```

It also removes files that the place doesn't have, so commit your work first.

## Build a place

```sh
evi build                     # build/game.rbxl
evi build -o game.rbxlx       # somewhere else, here as XML
```

`build_output` in `evi.toml` changes the default.

### Leave out development files

A place for players doesn't need everything. `evi build` and `evi rbx publish` leave out whatever you list in `evi.toml`:

```toml
[build]
exclude = [
  "*.story.luau",     # in every folder
  "*.spec.luau",
  "src/shared/debug", # this folder and everything in it
  "!src/shared/debug/Log.luau", # except for this
]
```

## Leave out of Git

evi can make these again at any time. `evi init` puts them in `.gitignore` for a new
game:

```text
/build/
/coverage/
/src/shared/roblox.luau
```

With Wally packages, add `/Packages/`, `/ServerPackages/` and `/DevPackages/`.
