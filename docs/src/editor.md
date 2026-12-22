# Set up your editor

evi has its own Luau language server, `evi lsp`. It is luau-lsp with a few things
added:

- Lint messages from selene while you type.
- Formatting with StyLua.
- A sourcemap that stays up to date without Rojo.
- The type checker flags from `evi.toml`, so the editor and `evi check` agree.

## VS Code

Install the
[Luau LSP extension](https://marketplace.visualstudio.com/items?itemName=JohnnyMorganz.luau-lsp)
and point it to evi in the `.vscode/settings.json` of your project. `evi init` does this
for a new game:

```json
{
  "luau-lsp.server.path": "~/.evi/evi",
  "luau-lsp.sourcemap.autogenerate": false,
  "luau-lsp.sourcemap.enabled": false
}
```

The path is the same for everyone, on Windows too. evi makes that file each time you run
it, and the file starts the evi that you used last. So if VS Code says that it does not
exist, run `evi` once.

When your projects have different versions of evi, run `evi` in the one you're going to
work on, then run "Luau: Reload Language Server" in VS Code.

You don't need the StyLua and selene extensions next to it.

## With the extension's own server

If you'd rather keep the server that comes with the extension, let evi make its
sourcemap:

```json
{
  "luau-lsp.sourcemap.generatorCommand": "evi sourcemap",
  "luau-lsp.sourcemap.useVSCodeWatcher": true
}
```

## Other editors

Any editor with support for language servers can run `evi lsp` since it talks over
standard input and output.
