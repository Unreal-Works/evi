# Rustudio

[Rustudio](https://github.com/rustudio-org/rustudio) is an open source remake of
Roblox Studio. It can play a place without a window or a graphics card, so evi uses it
to run [tests](test.md) and scripts, also on Linux and in [CI](ci.md).

It isn't Roblox's own engine. Check in Studio before you publish.

## Install

evi doesn't include it. With mise:

```toml
[tools]
"github:rustudio-org/rustudio" = "latest"
```

Any other way to install it is fine too. evi takes the first one that it finds:

1. `rustudio.bin` in `evi.toml`.
2. The `EVI_RUSTUDIO` environment variable.
3. `rustudio` on `PATH`.
4. The place where Rustudio's own installer puts it.

## Run a script in the game

```sh
evi run scripts/count-parts.luau
```

This builds the game, plays it, and runs the script on the server. The run ends when
the script returns.

```lua
print(#workspace:GetDescendants())
```

It fails if the script throws an error, or if anything else in the game writes one to
the Output. To print a result at the end, pass it to `EndTest`:

```lua
game:GetService("StudioTestService"):EndTest("42 parts")
```

[Commands](commands.md#evi-run) has the options, such as `--client` and `--timeout`.

## Use it instead of Studio

On Linux, `evi dev --open` opens Rustudio. On other systems, set `studio.bin` to
`rustudio`.

evi can't install its Studio plugin there, so build it from evi's source and pass it
along:

```sh
evi tool rojo build vendor/rojo/plugin.project.json -o EviPlugin.rbxm
```

```toml
[studio]
args = ["--plugin", "/path/to/EviPlugin.rbxm"]
```

## Rustudio's own commands

`evi rustudio` passes everything on to the Rustudio that evi found:

```sh
evi rustudio --stats build/game.rbxl
```
