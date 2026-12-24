# Assets

Put images and sounds in `assets/` and use them right away without uploading to Roblox:

```luau
local Roblox = require(ReplicatedStorage.Shared.roblox)

imageLabel.Image = Roblox.assets.ui.coin -- assets/ui/coin.png
```

evi writes `src/shared/roblox.luau` from the files in the folder, and `evi dev` keeps
it up to date while you add, change and rename them. SVGs are drawn as images. The
module can always be made again, so Git should ignore it, like Wally's packages. It also
has the [passes, products and badges](rbx.md#passes-products-and-badges) of the game.

## Before a file is on Roblox

A file that isn't on Roblox yet only works on computers that have it. evi copies it
to the content folder of Studio and Rustudio and uses its `rbxasset://` path.
Teammates who run `evi dev` get the same path, because it comes from the contents of
the file.

If evi can't find the content folder, set it in `evi.toml`:

```toml
[studio]
content = "path/to/content"
```

Studio only loads models and animations from Roblox, so their value is empty until
they are uploaded.

## Building a place for players

[`evi rbx sync`](rbx.md) puts your files on Roblox. `evi build` only uses assets that
are on Roblox, and stops when one isn't. `evi build --local` bypasses that and builds
the place just for you.

evi can't stop you from publishing straight from Studio. If such a place has local
files in it, the module prints a warning on the live server.

## Settings

`path` says where the files are and `output` where the module goes:

```toml
[rbx]
output = "src/shared/roblox.luau"

[rbx.assets]
path = "assets"
```

[evi.toml](config.md#assets) lists the others, such as more than one folder.

IDs are kept in [`evi.lock`](rbx.md#evilock).

## From `[assets]` to `[rbx.assets]`

evi used to write one module for assets and another for the IDs of products and the
like. Now it stops at an `[assets]` section and shows what to write instead:

- The settings go under `[rbx.assets]`, but `output` and `typescript` go under `[rbx]`.
- `require(Shared.assets)` becomes `require(Shared.roblox).assets`.
- With `inputs`, each folder is a table in there instead of a module.
- Delete the old module and add the new one to `.gitignore`.

`evi.lock` stays as it is, so nothing is uploaded again.
