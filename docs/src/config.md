# evi.toml

Every setting with its default. All of them are optional, and so is the file. Settings
with a `#` in front have no default.

evi reads `evi.toml` from the folder that you run it in. `--config` picks another file.
Paths in it start from the folder that you run evi in. evi stops at a setting
that it doesn't know under `[build]`, `[rbx]`, `[fmt]`, `[lint]`, `[analyze]` and `[tools]`.
Anywhere else it says nothing, but your editor can.

## In your editor

A new `evi.toml` starts with this line:

```toml
#:schema https://unreal-works.github.io/evi/evi.schema.json
```

With it, editors complete settings, show what they do, and mark the ones that don't
exist. Add it to the top of an `evi.toml` that you already have. In VS Code, this needs
an extension for TOML, such as
[Even Better TOML](https://marketplace.visualstudio.com/items?itemName=tamasfe.even-better-toml)
or [Tombi](https://marketplace.visualstudio.com/items?itemName=tombi-toml.tombi).

## Project

```toml
[project]
rojo_project = "default.project.json"

# The sourcemap for analysis when there is no Rojo project to make one from
sourcemap_path = "sourcemap.json"

# Where evi build writes
build_output = "build/game.rbxl"

# What fmt, lint, analyze and coverage look at
src_dirs = ["src"]

# What evi dev opens instead of build_output
# place_file = "build/game.rbxl"
```

## Build

What `evi build` and `evi rbx publish` leave out of
[places for players](start.md#leave-out-development-files):

```toml
[build]
# Files and folders, as in .gitignore. "!" brings something back.
exclude = []

# true keeps Wally's DevPackages, which are left out otherwise
dev_packages = false
```

## Aliases

Short names for `require("@name/...")`.

Every direct folder inside `project.src_dirs` (such as `src/client`, `src/server` and
`src/shared`) and every installed Wally package in `Packages`, `ServerPackages` and
`DevPackages` is available automatically under its own name:

```luau
local Vide = require("@Vide")
local appStore = require("@client/stores/appStore")
```

In [tests](test.md), `@JestGlobals` is evi's Jest, unless one of these has that name.

Add extra aliases or override automatic ones under `[aliases]`:

```toml
[aliases]
modules = "modules"
Vide = "modules/Vide"
```

## Studio

```toml
[studio]
# Open Studio with evi dev: true for the place on this computer, or the ID of a
# place on Roblox, which has to be in the game of rbx.universe. -1 is the place that
# players of that game start in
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

## Plugins

[Plugins](plugins.md) each have a name of your own, for the folder that they are in:

```toml
[plugins]
# datastore = "plugins/datastore"
```

With options, which are up to the plugin:

```toml
[plugins.datastore]
path = "plugins/datastore"
options = { folder = "data" }
```

## Roblox

What [`evi rbx`](rbx.md) needs to know:

```toml
[rbx]
# The game, from its address in the Creator Hub
# universe = 1234567890

# Who owns the game, and so its assets: a "group" or a "user"
# creator = { type = "group", id = 1234567 }

# The module that evi writes, with the assets and IDs of everything below.
# This is the default with [rbx.assets]. Otherwise, there is no module without it.
# output = "src/shared/roblox.luau"

# Also write a .d.ts file next to the module
typescript = false

# Who pays for badges past the free ones, instead of the owner: "group" or "user"
# badge_payment_source = "user"
```

### Assets

[Assets](assets.md) are on when this section is there. They need nothing else under
`[rbx]` until you upload them:

```toml
[rbx.assets]
# A folder, or a glob such as "assets/**/*.png"
path = "assets"

# "nested" for assets.ui.coin, "flat" for assets["ui/coin"]
style = "nested"

# Keep file extensions in the names, as in assets.ui["coin.png"]
extensions = false

# Content values instead of strings
content = false

# Clean up the edges of transparent images
bleed = true

# Assets on Roblox that have no file here
[rbx.assets.existing]
# "ui/robux.png" = 123456789
```

For more than one folder, give each a section. They replace `path` and `existing` above,
and each gets a table, such as `assets.icons`:

```toml
[rbx.assets.inputs.icons]
path = "icons"
# bleed = false
# existing = { "robux.png" = 123456789 }

[rbx.assets.inputs.sounds]
path = "sounds/**/*.ogg"
```

### The game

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
different there, apart from `output`, `typescript` and `assets`:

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

## Formatting

For `evi fmt`. This takes everything that
[`stylua.toml`](https://github.com/JohnnyMorganz/StyLua#options) does:

```toml
[fmt]
syntax = "Luau"
column_width = 120
indent_type = "Tabs"
indent_width = 4
quote_style = "AutoPreferDouble"
call_parentheses = "Always"
collapse_simple_statement = "Never"
space_after_function_names = "Never"
block_newline_gaps = "Never"
sort_requires = { enabled = false }
```

Files keep the line endings that they have. To give all of them the same ones, set
`line_endings` to `"Unix"` or `"Windows"`.

evi doesn't use these if there is a `stylua.toml` or `.stylua.toml` next to `evi.toml`.

## Linting

For `evi lint`. This takes everything that
[`selene.toml`](https://kampfkarren.github.io/selene/usage/configuration.html) does:

```toml
[lint]
# The standard library. "roblox+mine" adds the one in mine.yml.
std = "roblox"

# Globs of files to leave out
exclude = []

# "allow", "warn" or "deny" for each rule
[lint.rules]
# shadowing = "allow"

# Options of a rule
[lint.config]
# unused_variable = { ignore_pattern = "^_" }
```

evi doesn't use these if there is a `selene.toml` next to `evi.toml`.

## Types

For `evi analyze`:

```toml
[analyze]
# The type solver: "new" or "old"
solver = "new"

# Extra globs to ignore, added to Packages, ServerPackages and DevPackages
ignore = []

# Extra Luau FFlags
# fflags = { SomeFlag = true }

# For files without --!strict or the like: "strict", "nonstrict" or "nocheck"
language_mode = "strict"

# Luau's own lints, with "*" for all of them
# lint = { LocalUnused = false }

# Fail when there is one of these lints, instead of only showing it
lint_errors = false

# Globals to accept
globals = []

# Extra aliases (prefer top-level [aliases], which also works in Studio)
# aliases = { lib = "src/shared/lib" }

# Use this .luaurc instead of the settings from language_mode on
# base_luaurc = "path/to/.luaurc"
```

A `.luaurc` in the project goes on top of these. When you open a folder with several
projects in an editor, the language server takes these from the first one.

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

# Have a player in the game (unset, there is one with run_scripts)
# player = true

# Number of Rustudio workers to run in parallel (unset chooses automatically)
# workers = 4

# Test files that several workers can share
split = []

# Steps a second on a simulated clock, which doesn't wait for real time
# simulated_fps = 60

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

# Experimental: evi dev serves Rustudio's web version, with the place open in it
[rustudio.experimental_web]
enabled = false

# Open it in the browser with evi dev, whether or not Studio opens
auto_open = false

# Load the plugins from Roblox Studio there too
studio_plugins = true
```

[Rustudio](rustudio.md#in-the-browser) has more about the web version.

## Tools

How to run each tool in evi: `tools.rojo`, `tools.selene`, `tools.wally`,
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
