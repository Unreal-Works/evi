# evi.toml

Every setting with its default. All of them are optional, and so is the file. Settings
with a `#` in front have no default.

evi reads `evi.toml` from the folder that you run it in. `--config` picks another file.
Paths in it start from the folder that you run evi in. evi stops at a setting
that it doesn't know under `[assets]`. Anywhere else it says nothing, so check the
spelling if one has no effect.

## Project

```toml
[project]
name = "roblox-project"
rojo_project = "default.project.json"
sourcemap_path = "sourcemap.json"

# Where evi build writes
build_output = "build/game.rbxl"

# What fmt, lint, analyze and coverage look at
src_dirs = ["src"]

# What evi dev opens instead of build_output
# place_file = "build/game.rbxl"

# Or a place on Roblox, which needs both
# place_id = 1234567890
# universe_id = 9876543210
```

## Studio

```toml
[studio]
# Open Studio with evi dev
auto_open = false

# Connect the Studio that evi dev opens
auto_connect = true

# The program to open instead of the installed Studio
# bin = "vinegar"

# More arguments for it
args = []

# Its content folder, if evi can't find it
# content = "path/to/content"
```

## Dev server

```toml
[bridge]
listen_host = "127.0.0.1"
listen_port = 34872

# Write changes from Studio to your files
syncback = true

# false turns syncback off too
enabled = true

# Not used yet
upstream_port = 34873
format_on_write = false
lint_on_sync = false
intercept_open = true
```

## Assets

[Assets](assets.md) are on when this section is there:

```toml
[assets]
# A folder, or a glob such as "assets/**/*.png"
path = "assets"

# The module that evi writes
output = "src/shared/assets.luau"

# "nested" for assets.ui.coin, "flat" for assets["ui/coin"]
style = "nested"

# Keep file extensions in the names, as in assets.ui["coin.png"]
extensions = false

# Content values instead of strings
content = false

# Also write a .d.ts file next to the module
typescript = false

# Clean up the edges of transparent images
bleed = true

# Assets on Roblox that have no file here
[assets.existing]
# "ui/robux.png" = 123456789
```

For more than one module, give each folder a section. They replace `path`, `output` and
`existing` above:

```toml
[assets.inputs.icons]
path = "icons"
output = "src/client/icons.luau"
# bleed = false
# existing = { "robux.png" = 123456789 }

[assets.inputs.sounds]
path = "sounds/**/*.ogg"
output = "src/shared/sounds.luau"
```

## Roblox

```toml
[rbx]
# Who owns the game, and so its assets: a "group" or a "user"
# creator = { type = "group", id = 1234567 }
```

## Checks

The steps of `evi check`:

```toml
[checks]
fmt = true
lint = true
sourcemap = true
analyze = true
```

## Tests and coverage

```toml
[test]
# A Jest in the place, a model, a project file, a directory, or "bundled"
# jest = "game.ReplicatedStorage.DevPackages.Jest"

# Seconds
timeout = 60

# Also run the game's own scripts
run_scripts = false

[test.coverage]
enabled = false
directory = "coverage"

# text, text-summary, lcov, json, json-summary
reporters = ["text", "lcov"]

# Also list files that no test loads
include = []
exclude = []

# Lowest percentages that pass
[test.coverage.threshold]
# statements = 80
# branches = 80
# functions = 80
# lines = 80
```

Without `jest`, evi uses the Jest in the place, or its own if there is none.

## Rustudio

```toml
[rustudio]
# Without this, evi looks in the usual places
# bin = "rustudio"

# More arguments for every run
args = []
```

## Tools

There is one section for each tool in evi: `tools.rojo`, `tools.selene`, `tools.wally`,
`tools.asphalt`, `tools.luau_lsp` and `tools.stylua`.

```toml
[tools.rojo]
# false makes the commands that need it fail. evi check skips it.
enabled = true

# Run this program instead of the one in evi
# bin = "path/to/rojo"

# More arguments for the tool
args = []
```
