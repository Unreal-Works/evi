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
and point it to evi in your `settings.json`:

```json
{
  "luau-lsp.server.path": "~/.local/share/mise/shims/evi",
  "luau-lsp.sourcemap.autogenerate": false,
  "luau-lsp.sourcemap.enabled": false
}
```

The path is where mise puts evi on Linux and macOS. Without mise, or on Windows, use
the path of your `evi` program.

You don't need the StyLua and selene extensions next to it.

`evi lsp` picks up `solver`, `fflags`, `ignore`, and `base_luaurc` from
`[tools.luau_lsp]` in `evi.toml` (as well as `--flag` entries in `args`), so the editor
and `evi check` stay in sync without duplicating those settings in VS Code.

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

Any editor with support for language servers can run `evi lsp`. It talks over standard
input and output.

## "Unknown require" in tests

The Jest that `evi test` uses isn't in your project. For the editor, evi puts its types
in your temporary folder and adds them to `sourcemap.json`. If a test still shows
"Unknown require":

- **After cloning:** run `evi sync`. The sourcemap can't be made while packages are
  missing.
- **When it worked before:** run `evi check`, which writes the types and the sourcemap
  again. This happens after the temporary folder was cleared, or when another tool
  wrote `sourcemap.json`.
- **With the extension's own server:** set `generatorCommand` as shown above.
