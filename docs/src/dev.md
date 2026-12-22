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

## Connect by hand

evi installs its Studio plugin when it opens Studio. If you open Studio yourself,
install the plugin once and press **Connect** in it:

```sh
evi plugin install
```

Use this plugin and not the one from Rojo, which can't write changes back.

A place on Roblox also needs connecting by hand. evi opens it when both IDs are set:

```toml
[project]
place_id = 1234567890
universe_id = 9876543210
```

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

## Which Studio opens

- **Windows and macOS:** the installed Studio.
- **WSL:** Studio on the Windows side, also from Bloxstrap or Fishstrap.
- **Linux:** [Rustudio](rustudio.md), if it's installed.

`studio.bin` picks another program, such as `vinegar`, and `studio.args` adds
arguments to it.
