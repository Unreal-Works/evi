# Roblox

`evi rbx` keeps Roblox in line with your project:

```sh
evi rbx check   # shows what is different
evi rbx sync    # shows the same, asks, and changes it on Roblox
```

## The API key

`evi rbx check` works without a key, the other commands need one. evi reads
`ROBLOX_API_KEY` from the environment, or from `.env`:

```sh
ROBLOX_API_KEY=your-key
```

Without one, they print a link to Roblox's page for a new key, with the right
permissions already chosen.

## Assets

`evi rbx sync` uploads the [assets](assets.md) that aren't on Roblox yet. They go to
the creator in `evi.toml`:

```toml
[rbx]
creator = { type = "group", id = 1234567 } # or "user", whoever owns the game
```

Roblox keeps every upload under a permanent ID, and sounds count toward a monthly
limit, so evi shows the list and asks first. An upload that would cost Robux is
refused. IDs are saved one by one, so a sync that was stopped continues where it was.

## A game that exists already

```sh
evi rbx import --universe 1234567890
```

This adds the passes, products, badges, places, and settings of a game to `evi.toml`,
and their IDs to `evi.lock`. It only reads from Roblox. Run it again later to add what
someone made in the Creator Hub. What `evi.toml` already has stays as it is.

## Passes, products, and badges

Describe what players can buy and earn in `evi.toml`:

```toml
[rbx]
universe = 1234567890                      # the game, from its address in the Creator Hub
creator = { type = "group", id = 1234567 }
output = "src/shared/roblox.luau"          # their IDs, for your code

[rbx.products.shard_pouch]                 # bought again and again
name = "Shard Pouch"
description = "A handful of shards."
price = 49
icon = "icons/pouch.svg"

[rbx.passes.vip]                           # bought once
name = "VIP"
price = 199
is_for_sale = true                         # true by default for a new pass with a price

[rbx.badges.first_win]
name = "First Win"
icon = "icons/win.png"                     # a new badge needs one
is_enabled = true
```

evi writes their IDs to the `output` module, which Git should ignore. It is the one that
has your [assets](assets.md) too:

```luau
local Roblox = require(ReplicatedStorage.Shared.roblox)

MarketplaceService:PromptProductPurchase(player, Roblox.products.shard_pouch.Id)
```

The ID is 0 until the first sync. Players can read everything in the module when it is in
a folder that they get, such as one in `ReplicatedStorage`.

The first sync finds what the game already has by its name. After that the key in
`evi.toml`, such as `shard_pouch`, counts, so you can rename anything. If Roblox has two
with the same name, evi asks you to pick one with `id`.

What you leave out, such as a description, stays the way it is on Roblox. evi never
deletes anything there either: a product that you take out of `evi.toml` stays.

### Badges can cost Robux

Roblox gives a game 5 free badges a day and asks 100 Robux for each one after that. evi
leaves those out unless you add `--allow-paid-badges`. The owner of the game pays,
unless `badge_payment_source` under `[rbx]` is `"user"` or `"group"`.

## The game and its places

```toml
[rbx.game]
name = "Shard Miner"
description = "Dig, sell, repeat."
icon = "store/icon.png"
playable_devices = ["computer", "phone", "tablet"] # also "console" and "vr"
max_players = 12
private_server_cost = 100                  # 0 for free, or "disabled"

[rbx.places.lobby]                         # every place but the one players start in
name = "Lobby"
server_size = 40
project = "lobby.project.json"             # what to publish there
create = true                              # make it if the game doesn't have it
```

Changing the price of private servers cancels everyone's subscription to one. evi says
so before it asks. A place can't be deleted, so evi only makes one with
`create = true`.

Roblox refuses changes to a place that someone has open in Team Create.

## Thumbnails

```toml
[rbx.thumbnails]
game_page = [                              # up to 10, in this order
  { image = "store/cave.png", alt_text = "A miner in a cave" },
  "store/shop.png",
]
home_page = ["store/a.png", "store/b.png"] # up to 5
```

On the home page, Roblox shows every player the one they are most likely to press.

Pictures are uploaded once, however often you move them around. Pictures and videos on
the game page that evi didn't upload stay, after the ones in `evi.toml`. The home page
only shows the ones in `evi.toml`.

## Publishing

```sh
evi rbx publish         # the main place, and those with a project or file
evi rbx publish lobby   # only this one, or "start" for the main place
```

evi builds the places and asks before it publishes them. It stops when an asset isn't on
Roblox yet, so a path that only works on your computer never reaches players.
[Development files](start.md#leave-out-development-files) are left out. Syncing never
publishes a place.

`file` instead of `project` publishes a place file that is already there.

## A copy of the game for testing

Give the copy a name and its universe:

```toml
[rbx.environments.dev]
universe = 9876543210
name_prefix = "[dev] "                     # for the name of the game and its places
products.shard_pouch.price = 1             # anything can be different there
```

```sh
evi rbx check --env dev
evi rbx sync --env dev
evi rbx publish --env dev
```

It gets its own IDs. The Luau module knows all of them and picks the right ones by
`game.GameId`, so both games run the same build. Assets are the same in every copy, so
`assets` and `output` can't be different there. If the copy has another `creator`,
`evi rbx publish --env dev` uses the IDs that the assets have for that one.

## In CI

`evi rbx check` works without a key: it compares the project with `evi.lock`. It fails
when something was never synced, so it can run on every pull request. With a key it
also looks at Roblox, and points out what someone changed there since the last sync.

Without a terminal, `evi rbx sync` needs `--yes`.

## evi.lock

`evi.lock` remembers what is on Roblox. Assets are listed by their contents, so
renaming a file never uploads it again. Commit it. If a merge leaves both sides in it,
evi keeps both.
