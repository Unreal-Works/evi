# Assets

Put images and sounds in `assets/` and use them right away. No upload, no API key:

```luau
local assets = require(ReplicatedStorage.Shared.assets)

imageLabel.Image = assets.ui.coin -- assets/ui/coin.png
```

evi writes `src/shared/assets.luau` from the files in the folder, and `evi dev` keeps
it up to date while you add, change and rename them. SVGs are drawn as images. The
module can always be made again, so Git should ignore it, like Wally's packages.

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

Models and animations are the exception. Studio only loads those from Roblox, so their
value is empty until they are uploaded, and evi says so.

## Building a place for players

`evi build` only uses assets that are on Roblox, and stops when one isn't.
`evi build --local` makes a place that only you open.

evi can't stop you from publishing straight from Studio. If such a place has local
files in it, the module prints a warning on the live server.

## Settings

`path` and `output` say where the files are and where the module goes:

```toml
[assets]
path = "assets"
output = "src/shared/assets.luau"
```

[evi.toml](config.md#assets) lists the others, such as a module for each of several
folders.

## evi.lock

`evi.lock` remembers which files are on Roblox, by their contents. Commit it. If a
merge leaves both sides in it, evi keeps both.

## Coming from Asphalt

Run `evi migrate` once. It moves the settings to `evi.toml` and the IDs to `evi.lock`,
so nothing has to be uploaded again.
