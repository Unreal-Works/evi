# Develop in Studio

```sh
evi dev --open
```

This serves the project and opens it in Studio, already connected. Changes to your
files show up in Studio, and changes in Studio are written back to your files.

To open Studio every time, set `auto_open` in `evi.toml`. `--no-open` then skips it
once.

```toml
[studio]
auto_open = true
```

evi opens `project.place_file`, or `project.build_output` when that isn't set, and
builds the place first if the file doesn't exist. When you restart `evi dev`, a
Studio that it opened before connects again by itself.

## Open a place on Roblox

Set `auto_open` to the ID of the place, which `print(game.PlaceId)` shows in Studio:

```toml
[studio]
auto_open = 1234567890

[rbx]
universe = 9876543210
```

`rbx.universe` is the game that the place is in. With `auto_open = -1`, evi asks Roblox
for the place that players of the game start in, which needs no API key.

Without `rbx.universe`, when only [Rustudio](rustudio.md) is installed, or when Roblox
doesn't answer, evi opens the local place instead and says why.
It can't tell when Studio itself fails to open the place, for example because you
aren't allowed to edit it.

evi can't connect such a place by itself, so press **Connect** in the plugin. The
first time, it shows what is different and asks before it changes anything. With
**Auto Reconnect** on in the plugin's settings, it connects by itself when you open
the same place again. Restarting `evi dev` opens another Studio, unless you use
`--no-open`.

## Connect by hand

evi installs its Studio plugin when it opens Studio. If you open Studio yourself,
install the plugin once and press **Connect** in it:

```sh
evi plugin install
```

Use this plugin and not the one from Rojo, which can't write changes back.

## Changes from Studio

evi writes a change back when the instance belongs to a folder that the project file
maps with `$path`. Scripts become `.luau` files and other instances become `.rbxmx`
files. Renaming and deleting work too.

These stay in Studio only:

- **Outside of a `$path`:** a new folder directly in ReplicatedStorage, for example,
  when only `ReplicatedStorage.Shared` is mapped.
- **Terrain and cameras.**
- **Changes while playing.**
- **Instances that you leave out:** give them an attribute `EviSync` set to `false`.

`evi dev --no-syncback` turns writing back off for one session, and `syncback = false`
under `[bridge]` for good.

## Your own logic

[Plugins](plugins.md) add to both ends of the connection: endpoints that the game can
call, and code that runs in Studio.

## Which Studio opens

- **Windows and macOS:** the installed Studio.
- **WSL:** Studio on the Windows side, also from Bloxstrap or Fishstrap.
- **Linux:** [Rustudio](rustudio.md), if it's installed.

There's also an experimental way to open the place [in the
browser](rustudio.md#in-the-browser).

`studio.bin` picks another program, such as `vinegar`, and `studio.args` adds
arguments to it.
