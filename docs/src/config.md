# evi.toml

Every setting with its default. All of them are optional, and so is the file. Settings
with a `#` in front have no default.

evi reads `evi.toml` from the folder that you run it in. `--config` picks another file.
Paths in it start from the folder that you run evi in. evi stops at a setting
that it doesn't know under `[assets]` and `[rbx]`. Anywhere else it says nothing, so
check the spelling if one has no effect.

## Project

```toml
[project]
name = "roblox-project"
rojo_project = "default.project.json"

# Where evi sourcemap and evi lsp write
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

What [`evi rbx`](rbx.md) needs to know:

```toml
[rbx]
# The game, from its address in the Creator Hub
# universe = 1234567890

# Who owns the game, and so its assets: a "group" or a "user"
# creator = { type = "group", id = 1234567 }

# The module that evi writes, with the IDs of everything below
# output = "src/shared/shop.luau"

# Who pays for badges past the free ones, instead of the owner: "group" or "user"
# badge_payment_source = "user"
```

Passes, products and badges have a section each, with a name of your own in it, such as
`shard_pouch`. Only the settings without a `#` are required. What you leave out stays
the way it is on Roblox.

```toml
[rbx.products.shard_pouch]
name = "Shard Pouch"
price = 49
# description = "A handful of shards."
# icon = "icons/pouch.svg"
# id = 1234567890              # which one it is on Roblox, if evi can't tell

[rbx.passes.vip]
name = "VIP"
# price = 199
# is_for_sale = true           # the default for a new pass with a price
# description = "A golden name."
# icon = "icons/vip.png"
# id = 1234567890

[rbx.badges.first_win]
name = "First Win"
# icon = "icons/win.png"       # required for a new badge
# is_enabled = true
# description = "Win a game."
# id = 1234567890
```

The game itself, where everything is optional:

```toml
[rbx.game]
# name = "Shard Miner"
# description = "Dig, sell, repeat."
# icon = "store/icon.png"
# playable_devices = ["computer", "phone", "tablet", "console", "vr"]
# max_players = 12
# private_server_cost = 100    # in Robux, 0 for free, or "disabled"
```

Its pictures. The ones on the game page can have a text for people who can't see them:

```toml
[rbx.thumbnails]
# game_page = [{ image = "store/cave.png", alt_text = "A cave" }, "store/shop.png"]
# home_page = ["store/a.png", "store/b.png"]
```

Its other places, each with a name of your own:

```toml
[rbx.places.lobby]
name = "Lobby"
# description = "Wait for a round."
# server_size = 40
# project = "lobby.project.json"   # what evi rbx publish builds
# file = "lobby.rbxl"              # or a place file to publish instead
# create = false                   # true makes the place if the game doesn't have it
# id = 1234567890
```

A copy of the game has a `universe` of its own, and anything else under `[rbx]` that is
different there:

```toml
[rbx.environments.dev]
universe = 9876543210
# name_prefix = "[dev] "       # in front of the name of the game and its places
products.shard_pouch.price = 1
```

## Checks

The steps of `evi check`:

```toml
[checks]
fmt = true
lint = true
analyze = true
```

## Tests and coverage

```toml
[test]
# A Jest in the place, a model, a project file, a directory, or "bundled"
# jest = "game.ReplicatedStorage.DevPackages.Jest"

# Where evi puts the bundled Jest (or a file passed to jest)
jest_path = ["ReplicatedStorage", "Jest"]

# Seconds that all tests together can take
timeout = 60

# Seconds that a test can go without a yield
script_timeout = 30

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
`tools.luau_lsp` and `tools.stylua`.

```toml
[tools.rojo]
# false makes the commands that need it fail. evi check skips it.
enabled = true

# Run this program instead of the one in evi
# bin = "path/to/rojo"

# More arguments for the tool
args = []
```

`tools.luau_lsp` also has settings of its own, shared between `evi analyze` and
`evi lsp`:

```toml
[tools.luau_lsp]
# "new" (default) or "old"
solver = "new"

# Extra globs to ignore, added to Packages, ServerPackages and DevPackages
ignore = []

# Base .luaurc file. Auto-detected from .luaurc if present; set to "" to disable
# base_luaurc = ".luaurc"

# Extra Luau FFlags
# fflags = { SomeFlag = true }
```
