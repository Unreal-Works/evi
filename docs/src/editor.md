# Set up your editor

evi has its own Luau language server, `evi lsp`. It is luau-lsp with a few things
added:

- Lint messages from selene while you type.
- Formatting with StyLua.
- A sourcemap of its own that stays up to date, without Rojo or a `sourcemap.json`.
- The settings from `evi.toml`, so the editor and `evi check` agree.
- No need to reload it when you change settings, add packages, or switch branches.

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

When your projects have different versions of evi, run `evi` in the one you're going to
work on, then run "Luau: Reload Language Server" in VS Code.

You don't need the StyLua and selene extensions next to it.

For `evi.toml` itself, get an [extension for TOML](config.md#in-your-editor).

## With the extension's own server

If you'd rather keep the server that comes with the extension, let evi's Rojo
make its sourcemap:

```json
{
  "luau-lsp.sourcemap.generatorCommand": "evi tool rojo sourcemap default.project.json --include-non-scripts -o sourcemap.json",
  "luau-lsp.sourcemap.useVSCodeWatcher": true
}
```

That server and other extensions don't read `evi.toml`. Give them a `.luaurc`,
`stylua.toml` or `selene.toml` if you change what those hold.

## Other editors

Any editor with support for language servers can run `evi lsp` since it talks over
standard input and output.
