# Plugins

A plugin adds a project's own logic to `evi dev`. It is a folder with one file for each
end of the connection, and either one is optional:

- **`server.luau`** runs in evi. It can use your files and answer requests of the game.
- **`studio.luau`** runs in evi's Studio plugin.

```toml
[plugins]
notes = "plugins/notes"
```

Restart `evi dev` after a change to `evi.toml`. It follows the plugin's own `.luau`
files by itself.

## The server

`server.luau` returns a function, which evi calls when it starts:

```luau
local fs = require("@lune/fs")

return function(server: EviServer)
	server.get("/notes/:name", function(request)
		return fs.readFile(`notes/{request.params.name}.txt`)
	end)
end
```

It is a [Lune](https://lune-org.github.io/docs) script, so all of Lune's libraries are
there, and Lune itself is part of evi. Paths start from the folder that you run evi in.

`server` has:

- **`get`, `post`, `put`, `patch` and `delete`** answer requests to a path. `:name`
  stands for one part of it, and `*` at the end for the rest. Paths under `/api` and
  `/evi` are taken, and `/rustudio` is with Rustudio
  [in the browser](rustudio.md#in-the-browser).
- **`options`** from `evi.toml`.
- **`name`** of the plugin, and the **`url`** of the server.

`request` has `method`, `path`, `params`, `query`, `headers` and `body`. The names of
headers are in lowercase.

A handler returns the body as a string or a buffer, or a table with `status`, `headers`
and `body`. An error in it becomes a response with status 500, and shows up in the
terminal.

## In the game

`@evi` says where the server is:

```luau
local HttpService = game:GetService("HttpService")

local evi = require("@evi")

if evi.url then
	print(HttpService:GetAsync(evi.url .. "/notes/todo"))
end
```

`evi.url` is only there in Studio while it's connected to `evi dev`. It is `nil` in
`evi test` and `evi run`, and always `nil` for players, so have something else to do
then. Places for players only have this one module, and nothing of your plugins.

Roblox only lets scripts on the server make requests, and only after the game allows
them:

```json
"HttpService": {
  "$properties": { "HttpEnabled": true }
}
```

The module is `ReplicatedStorage.evi`. If the project already has something with that
name, evi leaves it alone and there is no `evi.url`.

## Studio

`studio.luau` returns a function too, which runs once the place is in sync:

```luau
return function(studio: EviStudio)
	local toolbar = studio.plugin:CreateToolbar("Notes")

	return function()
		toolbar:Destroy()
	end
end
```

What it returns runs when Studio disconnects or before a new version of the plugin
starts, so clean up there.

`studio.plugin` is the
[`plugin`](https://create.roblox.com/docs/reference/engine/classes/Plugin) that Studio
gives to evi's own plugin. `studio.options`, `studio.name` and `studio.url` are the same
as on the server.

It can require other files in the folder, such as `require("./widget")`. The folder gets
to Studio the way Rojo would sync it, without `server.luau`.

## Keep a datastore in files

[examples/plugins](https://github.com/Unreal-Works/evi/tree/master/examples/plugins)
has a plugin that saves the game's data to files, so that playtests have data of their
own and you can read and change it. It comes with a module that uses the plugin during
`evi dev` and `DataStoreService` otherwise, and a button in Studio that deletes
everything.

## Types

`EviServer` and `EviStudio` are there without a require, as well as `EviRequest`,
`EviResponse` and `EviHandler`. To have `evi check` look at your plugins, add their
folder to the source folders:

```toml
[project]
src_dirs = ["src", "plugins"]
```

## Who can use a plugin

Plugins are code that runs on your computer, outside of any sandbox. Only use ones that
you trust, and only connect Studio to an `evi dev` that you trust, because it brings its
plugins along.

Other programs on your computer can make requests to a plugin, but websites that you
visit can't. With a `bridge.listen_host` that isn't your own computer, so can everyone
in that network.
