# evi

evi is an all-in-one program for making Roblox games outside of Studio. It has the tools that
you would otherwise install one by one.

| Feature                                 | Run                   | Built on                 |
| --------------------------------------- | --------------------- | ------------------------ |
| [Sync files with Studio](dev.md)        | `evi dev`             | Rojo                     |
| [Add your own logic to it](plugins.md)  | `evi dev`             | Lune                     |
| [Build a place](start.md#build-a-place) | `evi build`           | Rojo                     |
| [Use images and sounds](assets.md)      | `evi dev`             | Asphalt                  |
| [Install packages](packages.md)         | `evi add`, `evi sync` | Wally                    |
| [Format, lint and typecheck](check.md)  | `evi check`           | StyLua, selene, luau-lsp |
| [Run tests](test.md)                    | `evi test`            | Jest Roblox              |
| [Upload assets to Roblox](rbx.md)       | `evi rbx`             | rblxsync                 |
| [Code editor diagnostics](editor.md)    | `evi lsp`             | luau-lsp                 |

The tools are part of evi, so there is nothing else to install for them. Only
[Rustudio](rustudio.md), which runs tests and scripts without Studio, is separate.

[Install evi](install.md), then [start a project](start.md).
