# Rustudio

[Rustudio](https://github.com/rustudio-org/rustudio) is an open source remake of
Roblox Studio. It can play a place without a window or a graphics card, so evi uses it
to run [tests](test.md) and scripts, also on Linux and in [CI](ci.md).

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

## In the browser

> This is experimental. It can change or go away in any version of evi.

Rustudio also has a version that runs in a browser. evi can serve it next to your
project, with the place already open and connected:

```toml
[rustudio.experimental_web]
enabled = true

# Open it in your browser every time that you run evi dev
auto_open = true
```

`evi dev` prints its address, for when you want to open it yourself. evi downloads it
from Rustudio's releases the first time, which is 73 MB. You don't have to install
Rustudio for this.

Studio doesn't change with this. `studio.auto_open` and `--open` are still only for
Studio, so you can have either one or both open. `evi dev --no-open` opens neither.

- **Syncing** works in both directions, like in Studio. Browsers stop the page while its
  tab is hidden, and it catches up when you go back to it.
- **Saving** with Ctrl+S writes to the place file, which is also the one that Studio
  opens. The page opens that file again when you reload it, so changes outside of your
  synced folders are lost without saving.
- **Plugins** that you have in Roblox Studio come along when the page loads. They and
  the syncing start once Rustudio has loaded everything, which takes longer the first
  time. evi only reads them, and what you change about them in the browser stays there.
  To leave them out, add `studio_plugins = false`.

Some things don't work there:

- Images, meshes and sounds from Roblox don't load, and you can't sign in.
- Files that only Studio has, such as [assets](assets.md) that aren't uploaded yet, don't
  load either.
- Plugins can make requests only to sites that allow it for browsers, and not to other
  programs on your computer.
- It opens the place file only, also when `studio.auto_open` is a place on Roblox.
- Only your own computer can use it, so `bridge.listen_host` has to stay on it.

## Rustudio's own commands

`evi rustudio` passes everything on to the Rustudio that evi found:

```sh
evi rustudio --stats build/game.rbxl
```
